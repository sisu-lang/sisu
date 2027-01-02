//! End to end: programs that need more than a `tests/run` or `tests/run-fail` case (see
//! `cases.rs`), such as a small stack, an allocation count or a generated source, and the bless
//! rules of the `cases` harness.

use std::ffi::{OsStr, OsString};
use std::fmt::Write as _;
use std::fs::{self, File};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::ExitStatusExt;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::thread;

mod scratch_path;
#[expect(dead_code, reason = "this binary uses only part of the shared helpers")]
mod support;

use scratch_path::{empty_dir, failing_cc, only_cc};
use support::fixture;
use support::selfhost;

const PROGRAMS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/programs");
const RUN: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/run");
const MIN: &str = "    let min = -9_223_372_036_854_775_807 - 1";
const MAX: &str = "    let big = 9_223_372_036_854_775_807";

/// Compiles `<dir>/<name>.sisu`, run from `dir`, into `<CARGO_TARGET_TMPDIR>/<name>`, or
/// `<name>-O2` with `o2`, passing `flags` to `sisu` too. Each flag adds its words to the file
/// name, so that two tests that build one program with other flags do not share a file.
fn compile_to_tmp(dir: &Path, name: &str, o2: bool, flags: &[&str]) -> PathBuf {
    let level = if o2 { "-O2" } else { "" };
    let words: Vec<&str> = flags.iter().map(|f| f.trim_start_matches('-')).collect();
    let words = if words.is_empty() {
        String::new()
    } else {
        format!("-{}", words.join("-"))
    };
    let exe = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}{level}{words}"));
    let flags: Vec<&str> = o2
        .then_some("-O2")
        .into_iter()
        .chain(flags.iter().copied())
        .collect();
    support::compile(dir, name, &exe, &flags);
    exe
}

/// Checks that `out` is a panic: exit 101, `stdout`, and exactly the panic line on stderr.
fn assert_panics(out: &Output, stdout: &str, stderr: &str) {
    assert_eq!(out.status.code(), Some(101), "the program should panic");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        stdout,
        "stdout should match"
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        stderr,
        "stderr should match"
    );
}

/// The programs the small-stack tests run. They are not `tests/run` cases: many objects
/// under Valgrind is too slow.
const SMALL_STACK: &[&str] = &[
    "longlist",
    "rightskew",
    "deepchain",
    "deepchain2",
    "dropmutual",
    "dropoptional",
    "dropmutualoptional",
    "enumlist",
    "enumfold",
    "enummutual",
    "enumeq",
    "deeppair",
    "dropleft",
    "eqleft",
    "eqorder",
    "eqtrail",
    "tailfresh",
    "tailpass",
    "tailreturns",
    "tail_match_walk",
    "showright",
    "showleft",
    "showmutual",
    "showinline",
    "showoptionallink",
    "chainarray",
    "chainoptarray",
    "chainnested",
    "chaininline",
    "chaingeneric",
    "chainboxed",
    "chainmutual",
    "chaintree",
    "chaincomponent",
    "widetree",
    "chaintwice",
    "nestedenums",
    "chainwrapped",
    "chainrepeat",
    "anychain",
    "anychainoptional",
    "anychaingeneric",
    "showarray",
    "eqarray",
    "anyshow",
    "dbgarray",
    "deepshapes",
    "structorder",
    "structchain",
    "mixedcycle",
    "closure_chain",
];

/// GIVEN the `tests/programs` directory
/// WHEN its files are listed
/// THEN they are exactly the `.sisu` files of the `SMALL_STACK` programs
#[test]
fn programs_directory_should_hold_only_the_small_stack_programs() {
    let mut files: Vec<String> = fs::read_dir(PROGRAMS)
        .expect("tests/programs should be readable")
        .map(|entry| entry.expect("a directory entry should be readable").path())
        // Tools may leave a directory here, such as `.claude/`; only files are programs.
        .filter(|path| !path.is_dir())
        .map(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .expect("a file name should be UTF-8")
                .to_string()
        })
        .collect();
    files.sort();
    let mut expected: Vec<String> = SMALL_STACK
        .iter()
        .map(|name| format!("{name}.sisu"))
        .collect();
    expected.sort();
    assert_eq!(files, expected);
}

/// The `N` of the `total heap usage: N allocs` line in Valgrind's stderr, thousands separators
/// removed; panics when the line is missing.
fn allocs_in(valgrind_stderr: &str) -> u64 {
    let (_, after) = valgrind_stderr
        .split_once("total heap usage: ")
        .unwrap_or_else(|| panic!("no `total heap usage` line in:\n{valgrind_stderr}"));
    let digits: String = after
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == ',')
        .filter(|c| *c != ',')
        .collect();
    digits
        .parse()
        .unwrap_or_else(|_| panic!("no allocation count after `total heap usage: ` in:\n{after}"))
}

/// Runs `exe` under Valgrind with `stdin` and returns its stdout and `allocs_in` of its stderr.
/// Valgrind runs without `-q`, which prints the heap summary.
fn heap_allocs(exe: &Path, stdin: &[u8]) -> (String, u64) {
    let out = support::Invocation::new(stdin.to_vec(), Vec::new()).run(exe, true);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{}: {stderr}", exe.display());
    (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        allocs_in(&stderr),
    )
}

/// Builds `<name>.sisu` once, with its first line `fn iterations() -> i64 { 1000 }` replaced by
/// `fn iterations() -> i64 { if (read_line() ?? "") == "go" { 1000 } else { 0 } }`, at `-O2` if
/// `o2`. Runs it with the line `go` and with the line `no`. Returns both runs' stdout and the
/// difference in allocations. The `no` run is the baseline: both runs read a line of the same
/// length, so the allocations of `read_line` cancel, as the runtime's do. LLVM cannot know the
/// count, so at `-O2` it cannot delete the loop.
fn extra_allocs(name: &str, o2: bool) -> (String, String, i64) {
    const FIRST_LINE: &str = "fn iterations() -> i64 { 1000 }\n";
    let source =
        fs::read_to_string(Path::new(RUN).join(format!("{name}.sisu"))).expect("reads the program");
    let rest = source
        .strip_prefix(FIRST_LINE)
        .unwrap_or_else(|| panic!("{name}.sisu should start with `{}`", FIRST_LINE.trim_end()));
    let calls = rest
        .lines()
        .map(|line| {
            line.split("//")
                .next()
                .unwrap_or_default()
                .matches("iterations()")
                .count()
        })
        .sum::<usize>();
    assert_eq!(
        calls, 1,
        "{name}.sisu: `iterations()` reads standard input, so a program calls it once, before any other `read_line`"
    );
    // `iterations()` reads the first line: `go` gives 1000 and `no` gives 0. LLVM cannot know the
    // count. A constant `0` makes the loop dead, and at `-O2` LLVM deletes an allocation that
    // nothing reads, which the other build still makes.
    let source = format!(
        "fn iterations() -> i64 {{ if (read_line() ?? \"\") == \"go\" {{ 1000 }} else {{ 0 }} }}\n{rest}"
    );

    // Own file name, so this build never shares an executable with the test of `<name>.out`.
    let exe = compile_tmp_for_valgrind(&format!("{name}_k"), &source, o2);
    let (stdout, allocs) = heap_allocs(&exe, b"go\n");
    let (base_stdout, base_allocs) = heap_allocs(&exe, b"no\n");
    let extra = i64::try_from(allocs).expect("a count fits i64")
        - i64::try_from(base_allocs).expect("a count fits i64");
    (stdout, base_stdout, extra)
}

/// GIVEN a Valgrind summary line `total heap usage: 1,004 allocs`
/// WHEN `allocs_in` reads it
/// THEN it returns 1004
#[test]
fn allocs_in_should_read_a_count_with_thousands_separators() {
    let stderr = "==1== total heap usage: 1,004 allocs, 1,004 frees, 9 bytes allocated";
    assert_eq!(allocs_in(stderr), 1004);
}

/// GIVEN Valgrind output that has no `total heap usage` line
/// WHEN `allocs_in` reads it
/// THEN it panics and names the missing line
#[test]
#[should_panic(expected = "no `total heap usage` line")]
fn allocs_in_should_panic_when_the_summary_line_is_missing() {
    allocs_in("==1== All heap blocks were freed -- no leaks are possible");
}

/// `first`, then the numbers 0 up to `count`, each on a line.
fn numbered_lines(first: &str, count: u32) -> String {
    use std::fmt::Write as _;
    (0..count).fold(format!("{first}\n"), |mut out, n| {
        writeln!(out, "{n}").expect("writing to a `String` should succeed");
        out
    })
}

/// One test per row, `allocation_counts::<program>`: (program, stdout of the run with `go`,
/// stdout of the run with `no`, extra allocations), checked against `extra_allocs` at both
/// optimization levels.
macro_rules! allocation_counts {
    ($(($name:ident, $stdout:expr, $base_stdout:expr, $extra:expr),)*) => {
        mod allocation_counts {
            $(
                #[test]
                #[cfg_attr(
                    not(target_os = "linux"),
                    ignore = "reads Valgrind's output, and Valgrind runs only on Linux"
                )]
                fn $name() {
                    for o2 in [false, true] {
                        assert_eq!(
                            super::extra_allocs(stringify!($name), o2),
                            ($stdout.to_string(), $base_stdout.to_string(), $extra),
                            "o2: {o2}"
                        );
                    }
                }
            )*
        }
    };
}

// The `ALLOCATIONS` table.
allocation_counts! {
    // `big = fill(big, i, i % 2 + 1)` writes in place.
    (handover, "999\n", "0\n", 0),
    // `set(mut big)` moves the only reference in and out of the call: no copy.
    (mut_big_local, "999\n", "0\n", 0),
    // A `mut` argument on a struct path or array element takes the value out with no copy.
    (mut_take_local, "999\n", "0\n", 0),
    (mut_take_field, "999\n", "0\n", 0),
    (mut_take_nested_field, "999\n", "0\n", 0),
    (mut_take_element_field, "999\n", "0\n", 0),
    (mut_take_element, "999\n", "0\n", 0),
    (mut_take_self_field, "999\n", "0\n", 0),
    (mut_take_wide_element, "999\n", "0\n", 0),
    (mut_take_two_elements, "999\n", "0\n", 0),
    // The store-back of `g.rows[1][0]` finds both arrays unique: no copy of a row.
    (mut_big_element, "999\n", "0\n", 0),
    // An unshared `any` box is mutated in place with no copy on each `mut self` call.
    (any_mut_self_unshared, "999\n", "0\n", 0),
    // `saved` is live across each write, so each `fill` copies once.
    (copies, "499500\n1000\n", "0\n0\n", 1000),
    // `for` over an array copies nothing.
    (walk, "10000000\n", "0\n", 0),
    // A literal lives in the program image: evaluating it allocates nothing.
    (literal, "3000\n", "0\n", 0),
    // One copy of the literal to capacity 2, then reallocations to 4, 8, ..., 1024. Valgrind
    // counts each `realloc` as an allocation.
    (append_local, "1001\nx\n", "1\na\n", 10),
    (append_assign, "1001\nx\n", "1\na\n", 10),
    // `saved` is live across each append, so each append copies once.
    (append_shared, "1001\n1000\nx\nx\n", "1\n1\na\na\n", 1000),
    (append_grow, "1001\nx\n", "1\na\n", 10),
    // A field or element append is in place too: one copy, then a reallocation per doubling.
    (append_field, "1001\nx\n", "1\na\n", 10),
    (append_field_assign, "1001\nx\n", "1\na\n", 10),
    (append_element, "1001\nx\n", "1\na\n", 10),
    // `xs` holds its array once, so each `push` is in place: the block of the literal, then a
    // reallocation at each doubling to 1024. Valgrind counts each `realloc` as an allocation.
    (push_local, "1001\n", "1\n", 10),
    // `saved` is live across each push, so each push copies once.
    (push_shared, "1001\n1000\n", "1\n1\n", 1000),
    // A field or element push is in place too.
    (push_field, "1001\n", "1\n", 10),
    (push_element, "1001\n", "1\n", 10),
    // Each interpolation allocates its result and nothing else.
    (interp, "9\ne\n", "1\n-\n", 1000),
    // Formatting and padding write into that result too: no buffer of their own.
    (interp_format, "    2.67| 日本  |7\n", "-\n", 1000),
    // An enum is held inline: building one whose payloads hold no object allocates nothing.
    (enum_alloc_plain, "1000\n", "0\n", 0),
    // Copying an enum retains its string payload or its boxes and never copies them.
    (enum_alloc_copy, "1000\ntrue\ntrue\n", "0\ntrue\ntrue\n", 0),
    // `Add(Num(1), Num(2))` allocates one box for each of its two fields, and nothing else.
    (enum_alloc_boxes, "1000\n", "0\n", 2000),
    // `match` hands the payload of a scrutinee in its last use to its binding: no array copy.
    (enum_alloc_handover, "1000\n", "0\n", 0),
    // The same through a box with count one: no array copy. Building into the old box
    // allocates nothing.
    (enum_alloc_handover_box, "1000\n", "0\n", 0),
    // Through a shared box: one new box and one array copy per step.
    (enum_alloc_shared_box, "1000\n499500\n", "0\n0\n", 2000),
    // Each step takes `e`'s two boxes apart for the new `Add`. Building into the old boxes
    // allocates nothing.
    (enum_alloc_rewrite, "12\n", "12\n", 0),
    // The same for an `Option`-shaped enum, whose value is the pointer to its box.
    (enum_alloc_chain_rewrite, "3\n", "3\n", 0),
    // `==` on right-deep values needs no buffer of pending pairs: only the 4 boxes per level.
    (enum_alloc_eq_right, "true\n", "true\n", 4000),
    // `print` of an enum writes into the output buffer with no text buffer: the pending list of
    // a right-leaning value stays in its first slot in the frame, so nothing is allocated. The
    // 4 boxes of the one value are built in both runs.
    (show_print, "start\n".to_string() + &"Add(Num(1), Add(Num(2), Num(3)))\n".repeat(1000), "start\n", 0),
    // A left-leaning value has two entries waiting at once, and the second spills the pending list
    // to the heap: one block for each `print`.
    (show_print_left, "start\n".to_string() + &"Add(Add(Num(1), Num(2)), Num(3))\n".repeat(1000), "start\n", 1000),
    // `e.to_string()` of an enum is one block, the result string, for each call and none for a
    // node, whatever the size of the tree.
    (show_string_small, "Num(1)\n", "-\n", 1000),
    (show_string_tree, "Add(Num(1), Mul(Num(2), Num(3)))\n", "-\n", 1000),
    // An interpolation with a compound part is one block too.
    (show_interp, "Add(Num(1), Mul(Num(2), Num(3)))!\n", "-\n", 1000),
    // An enum value converts into one counted box: one block for each conversion.
    (any_alloc_enum, "1500\n", "0\n", 1000),
    // `print` of an `i64` allocates nothing.
    (print_int, super::numbered_lines("start", 1000), "start\n", 0),
    // A range index shares the block of `xs`: taking `xs[1..4]` 1000 times allocates nothing.
    (slice_alloc, "5000\n", "0\n", 0),
    // Each of the 1000 calls of `make()` allocates the one block of `[0; 1000]`, and the search
    // on the slices of that array allocates nothing: the array is the slices' only holder, and a
    // borrowed slice is never copied.
    (slice_search_owned, "0\n", "0\n", 1000),
    // `t` is `s[..2]` of a unique `s`, so it does not end at the last byte of its block: the first
    // append copies it into a block with room for twice the new length, 6 bytes. The next 3
    // appends are in place. Then the block is reallocated at the lengths 7, 13, 25, 49, 97, 193,
    // 385 and 769, to the capacities 12, 24, ..., 1536. Valgrind counts each `realloc` as an
    // allocation: 1 copy and 8 reallocations.
    (substring_append, "1002\nx\n", "2\nb\n", 9),
    // The edges of the trim at a field store. A block of 32 elements is 256 bytes. A slice of 8
    // is exactly a quarter, so it is copied: the block of `all` and the copy in each round.
    (slice_trim_quarter, "8\n", "0\n", 2000),
    // A slice of 9 is more than a quarter: kept, so only the block of `all`.
    (slice_trim_over_quarter, "9\n", "0\n", 1000),
    // A block of 31 elements is 248 bytes, below 256: a slice of 1 is kept.
    (slice_trim_small_block, "1\n", "0\n", 1000),
    // The same edge for a string: 100 of 400 bytes is a quarter, and is copied. Each round makes
    // the array of chars, the block of the string, and the copy.
    (slice_trim_string_quarter, "100\n", "0\n", 3000),
    // A slice of a static string literal stays in its read-only block with no allocation.
    (slice_trim_string_literal, "4\n", "0\n", 0),
    // `words()` returns slices of the receiver's block: 1 `[string]` array per call, 0 per word.
    (words_alloc, "9000\n", "0\n", 1000),
    // A capture-free lazy iterator chain allocates nothing at either -O0 or -O2.
    (pipeline_chain_alloc, "126000\n", "0\n", 0),
}

/// GIVEN `pipeline_capture_alloc`, a lazy chain whose `filter` closure captures `step`
/// WHEN it runs `iterations()` times under Valgrind, built without and with `-O2`
/// THEN it makes 1000 extra allocations at `-O0` and 0 at `-O2`
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "reads Valgrind's output, and Valgrind runs only on Linux"
)]
fn pipeline_capture_alloc_should_elide_at_o2() {
    assert_eq!(
        extra_allocs("pipeline_capture_alloc", false),
        ("126000\n".to_string(), "0\n".to_string(), 1000),
        "o2: false"
    );
    assert_eq!(
        extra_allocs("pipeline_capture_alloc", true),
        ("126000\n".to_string(), "0\n".to_string(), 0),
        "o2: true"
    );
}

/// Checks that `program` and its `reference` make the same number of extra allocations under
/// Valgrind at both optimization levels.
fn assert_allocations_match(program: &str, reference: &str) {
    for o2 in [false, true] {
        assert_eq!(
            extra_allocs(program, o2).2,
            extra_allocs(reference, o2).2,
            "{program} against {reference}, o2: {o2}"
        );
    }
}

/// GIVEN `slice_push_grow` and `slice_push_grow_ref`, where the push onto `a[..3]` is the last use
/// of a block with room
/// WHEN both run under Valgrind, built with `-O2` and without
/// THEN they make the same number of extra allocations
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "reads Valgrind's output, and Valgrind runs only on Linux"
)]
fn slice_push_grow_allocations_should_match_the_reference() {
    assert_allocations_match("slice_push_grow", "slice_push_grow_ref");
}

/// GIVEN `slice_search` and `slice_search_ref`, binary search on slices versus `lo` and `hi`
/// WHEN both run under Valgrind, built with `-O2` and without
/// THEN they make the same number of extra allocations
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "reads Valgrind's output, and Valgrind runs only on Linux"
)]
fn slice_search_allocations_should_match_the_reference() {
    assert_allocations_match("slice_search", "slice_search_ref");
}

/// GIVEN `slice_some` and `slice_some_ref`, where `Some(xs[1..3])` is not a trim point
/// WHEN both run under Valgrind, built with `-O2` and without
/// THEN they make the same number of extra allocations
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "reads Valgrind's output, and Valgrind runs only on Linux"
)]
fn slice_some_allocations_should_match_the_reference() {
    assert_allocations_match("slice_some", "slice_some_ref");
}

/// GIVEN `struct_array_growth` and `struct_array_growth_ref`, an array of structs versus `i64`
/// WHEN both run under Valgrind, built with `-O2` and without
/// THEN they make the same number of extra allocations
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "reads Valgrind's output, and Valgrind runs only on Linux"
)]
fn struct_array_growth_allocations_should_match_the_reference() {
    assert_allocations_match("struct_array_growth", "struct_array_growth_ref");
}

/// GIVEN a queue of 1000 elements and a loop of `iterations() * 10` steps that drops its front
/// with `q = q[1..]` and pushes at its back
/// WHEN the program runs under Valgrind
/// THEN it makes fewer than 20 extra allocations, where a copy on each push would make 10 000
///
/// A push onto a window that does not cover its block copies it into a block twice as large, so
/// the loop copies about once in 1000 steps: about 10 copies.
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "reads Valgrind's output, and Valgrind runs only on Linux"
)]
fn slice_queue_should_copy_fewer_than_20_times() {
    for o2 in [false, true] {
        let (stdout, base_stdout, extra) = extra_allocs("slice_queue", o2);
        assert_eq!(
            (stdout.as_str(), base_stdout.as_str()),
            ("1000\n9999\n", "1000\n0\n")
        );
        assert!(extra < 20, "{extra} extra allocations, o2: {o2}");
    }
}

/// GIVEN the benchmark `bench/features/any_shapes`, which converts an enum value to `any Shape`
/// 3 times in each of 50 000 rounds, and passes each to a function that calls itself twice
/// WHEN it is built with `-O2` and run under Valgrind
/// THEN it makes at least 150 000 allocations, one box for each conversion: the optimizer did not
/// take the boxes out, so the benchmark measures them
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "reads Valgrind's output, and Valgrind runs only on Linux"
)]
fn any_shapes_should_keep_its_boxes_at_o2() {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../bench/features/any_shapes/main.sisu");
    let source = fs::read_to_string(path).expect("reads the benchmark");
    let (stdout, allocs) = heap_allocs(
        &compile_tmp_for_valgrind("any_shapes_bench", &source, true),
        b"",
    );
    assert_eq!(stdout, "99985\n749977\n");
    assert!(allocs >= 150_000, "{allocs} allocations");
}

/// The largest `mem_heap_B` of the snapshots in `massif_out`, the text that `valgrind
/// --tool=massif` writes; panics when it has no snapshot.
fn largest_snapshot(massif_out: &str) -> u64 {
    massif_out
        .lines()
        .filter_map(|line| line.strip_prefix("mem_heap_B="))
        .map(|bytes| {
            bytes
                .parse()
                .unwrap_or_else(|_| panic!("a number after `mem_heap_B=`, not `{bytes}`"))
        })
        .max()
        .unwrap_or_else(|| panic!("no snapshot in:\n{massif_out}"))
}

/// Runs `exe`, a `compile_tmp_for_valgrind` build, under `valgrind --tool=massif` and returns the
/// peak of the heap, the largest `mem_heap_B` of its snapshots.
fn peak_heap(exe: &Path) -> u64 {
    let out_file = exe.with_extension("massif");
    let mut out_option = OsString::from("--massif-out-file=");
    out_option.push(&out_file);
    let out = Command::new("valgrind")
        .arg("--tool=massif")
        .arg(out_option)
        .arg(exe)
        .output()
        .expect("valgrind starts");
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}: {}",
        exe.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    largest_snapshot(&fs::read_to_string(&out_file).expect("massif writes its file"))
}

/// GIVEN massif output with three snapshots of 1 000, 4 096 and 2 048 bytes of heap
/// WHEN `largest_snapshot` reads it
/// THEN it returns 4096, the largest, and not the last
#[test]
fn peak_heap_should_read_the_largest_snapshot() {
    let text = "desc: --tool=massif\ncmd: ./a\n#-----------\nsnapshot=0\n#-----------\ntime=0\n\
                mem_heap_B=1000\nmem_heap_extra_B=16\nmem_stacks_B=0\nheap_tree=empty\n\
                #-----------\nsnapshot=1\n#-----------\ntime=5\nmem_heap_B=4096\n\
                mem_heap_extra_B=16\nmem_stacks_B=0\nheap_tree=empty\n#-----------\n\
                snapshot=2\n#-----------\ntime=9\nmem_heap_B=2048\nmem_heap_extra_B=16\n\
                mem_stacks_B=0\nheap_tree=empty\n";
    assert_eq!(largest_snapshot(text), 4096);
}

/// Each row of `trim_should_bound_the_peak_heap`: the place that takes the slice, its program, the
/// last line the program prints (the field store prints `all.len()` before it), and the bound on
/// the peak heap in bytes.
/// `make` builds an array of 100 000 elements, or a string of 100 000 bytes, and returns a part
/// of two to ten of them; `main` keeps 100 such values.
/// Untrimmed, each holds the block of its `make`: 80 MB of arrays, or 10 MB of text.
const TRIMS: &[(&str, &str, &str, u64)] = &[
    (
        "a push",
        "fn make() -> [i64] {\n    let all = [7; 100000]\n    all[..2]\n}\n\
         fn main() {\n    let mut xs: [[i64]] = []\n    for _ in 0..100 { xs.push(make()) }\n\
         \x20   let mut sum = 0\n    for x in xs { sum += x[0] + x[1] }\n    print(sum)\n}\n",
        "1400\n",
        2_000_000,
    ),
    (
        "a field store",
        "struct Holder {\n    top: [i64]\n}\n\
         fn make() -> Holder {\n    let all = [7; 100000]\n    let mut h = Holder(top: [])\n\
         \x20   h.top = all[..10]\n    print(all.len())\n    h\n}\n\
         fn main() {\n    let mut hs: [Holder] = []\n    for _ in 0..100 { hs.push(make()) }\n\
         \x20   let mut sum = 0\n    for h in hs {\n        for v in h.top { sum += v }\n    }\n\
         \x20   print(sum)\n}\n",
        "7000\n",
        2_000_000,
    ),
    (
        "an enum payload",
        "enum Tok {\n    Word(string)\n    End\n}\n\
         fn make() -> Tok {\n    let text = string(['a'; 100000])\n    Tok.Word(text[..4])\n}\n\
         fn main() {\n    let mut toks: [Tok] = []\n    for _ in 0..100 { toks.push(make()) }\n\
         \x20   let mut sum = 0\n    for t in toks {\n        match t {\n\
         \x20           Word(s) => sum += s.len()\n            End => {}\n        }\n    }\n\
         \x20   print(sum)\n}\n",
        "400\n",
        1_000_000,
    ),
    (
        "through Some",
        "struct Holder {\n    top: [i64]?\n}\n\
         fn make() -> Holder {\n    let all = [7; 100000]\n    Holder(top: Some(all[..2]))\n}\n\
         fn main() {\n    let mut hs: [Holder] = []\n    for _ in 0..100 { hs.push(make()) }\n\
         \x20   let mut sum = 0\n    for h in hs {\n        if let Some(t) = h.top { sum += t[0] + t[1] }\n    }\n\
         \x20   print(sum)\n}\n",
        "1400\n",
        2_000_000,
    ),
    (
        "a fill",
        "fn make() -> [[i64]] {\n    let all = [7; 100000]\n    [all[..2]; 3]\n}\n\
         fn main() {\n    let mut xs: [[[i64]]] = []\n    for _ in 0..100 { xs.push(make()) }\n\
         \x20   let mut sum = 0\n    for x in xs { sum += x[0][0] + x[2][1] }\n    print(sum)\n}\n",
        "1400\n",
        2_000_000,
    ),
    (
        "to any",
        "fn make() -> any Display {\n    let all = [7; 100000]\n    let d: any Display = all[..2]\n    d\n}\n\
         fn main() {\n    let mut ds: [any Display] = []\n    for _ in 0..100 { ds.push(make()) }\n\
         \x20   let mut sum = 0\n    for d in ds { sum += d.to_string().len() }\n    print(sum)\n}\n",
        "600\n",
        2_000_000,
    ),
];

/// GIVEN a function that makes a large array or string and returns a small part of it, and a
/// `main` that keeps 100 such values, placed at a trim point
/// WHEN the program, built at `-O2`, runs under Valgrind's massif
/// THEN it prints the result that reads each slice, and its peak heap is below the row's bound,
/// where untrimmed slices would hold 80 MB (10 MB for the enum payload)
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "reads Massif's output, and Valgrind runs only on Linux"
)]
fn trim_should_bound_the_peak_heap() {
    let mut failures = Vec::new();
    for &(place, source, last, bound) in TRIMS {
        let name = format!("trim_{}", place.replace(' ', "_"));
        let exe = compile_tmp_for_valgrind(&name, source, true);
        let out = support::Invocation::default().run(&exe, false);
        let stdout = String::from_utf8_lossy(&out.stdout);
        if !stdout.ends_with(last) {
            failures.push(format!("{place}: printed {stdout}"));
        }
        let peak = peak_heap(&exe);
        if peak >= bound {
            failures.push(format!("{place}: peak {peak} B, bound {bound} B"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Compiles `tests/programs/<name>.sisu` without `-O2` and runs it under a 256 KiB stack.
fn run_in_small_stack(name: &str) -> Output {
    run_in_small_stack_at(name, false, &[])
}

/// `run_in_small_stack` with `-O2` if `o2`, and with `flags` passed to `sisu`.
fn run_in_small_stack_at(name: &str, o2: bool, flags: &[&str]) -> Output {
    let exe = compile_to_tmp(Path::new(PROGRAMS), name, o2, flags);
    Command::new("sh")
        .args(["-c", r#"ulimit -c 0 && ulimit -s 256 && exec "$0""#])
        .arg(exe)
        .output()
        .expect("sh starts")
}

/// Runs `<name>.sisu` under the small stack and checks that it exits 0 and prints `expected`.
fn assert_small_stack_prints(name: &str, expected: &str) {
    let out = run_in_small_stack(name);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{:?}: {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        expected,
        "stdout should match"
    );
}

/// GIVEN the `longlist` program, which builds a list of 100 000 nodes
/// WHEN it runs under a 256 KiB stack
/// THEN it exits 0 and prints 100000
#[test]
fn longlist_should_free_a_long_list_in_a_small_stack() {
    assert_small_stack_prints("longlist", "100000\n");
}

/// GIVEN the `rightskew` program, which builds a right-skewed tree of 100 000 nodes
/// WHEN it runs under a 256 KiB stack
/// THEN it exits 0 and prints 100000
#[test]
fn rightskew_should_free_a_long_tree_in_a_small_stack() {
    assert_small_stack_prints("rightskew", "100000\n");
}

/// `assert_small_stack_prints` at both levels: `-O2` must not need more stack either.
fn assert_small_stack_prints_at_both(name: &str, expected: &str) {
    for o2 in [false, true] {
        let out = run_in_small_stack_at(name, o2, &[]);
        assert_eq!(out.status.code(), Some(0), "-O2 {o2}: {:?}", out.status);
        assert_eq!(String::from_utf8_lossy(&out.stdout), expected, "-O2 {o2}");
    }
}

/// `assert_small_stack_prints_at_both` for a build with `--rc-checks`, which also checks that
/// the program freed every object: stderr has no `live objects at exit` line.
fn assert_small_stack_checks_at_both(name: &str, expected: &str) {
    for o2 in [false, true] {
        let out = run_in_small_stack_at(name, o2, &["--rc-checks"]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(
            out.status.code(),
            Some(0),
            "-O2 {o2}: {:?} {stderr}",
            out.status
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout), expected, "-O2 {o2}");
        assert!(
            !stderr.contains("live objects at exit"),
            "-O2 {o2}: {stderr}"
        );
    }
}

/// GIVEN the `enumlist` program, which builds a right-deep enum list of 100 000 cells
/// WHEN it runs under a 256 KiB stack, with and without `-O2`
/// THEN it exits 0 and prints 100000
///
/// A right-deep enum list of 100 000 cells frees its boxes from the pending list.
#[test]
fn enum_list_should_free_in_a_small_stack() {
    assert_small_stack_prints_at_both("enumlist", "100000\n");
}

/// GIVEN the `enumfold` program, which builds a left-deep fold of 100 000 `Add`s
/// WHEN it runs under a 256 KiB stack, with and without `-O2`
/// THEN it exits 0 and prints 100000
///
/// A left-deep fold of 100 000 `Add`s frees its boxes from the pending list.
#[test]
fn enum_fold_should_free_in_a_small_stack() {
    assert_small_stack_prints_at_both("enumfold", "100000\n");
}

/// GIVEN the `enummutual` program, which holds two chains through two enums that hold each other
/// WHEN it runs under a 256 KiB stack, with and without `-O2`
/// THEN it exits 0 and prints 100000 and `true`
///
/// Two chains through two enums that hold each other compare with `==` and free in one frame.
#[test]
fn mutual_enums_should_compare_and_free_in_a_small_stack() {
    assert_small_stack_prints_at_both("enummutual", "100000\ntrue\n");
}

/// GIVEN the `enumeq` program, which compares two pairs of enum lists of 100 000 cells
/// WHEN it runs under a 256 KiB stack, with and without `-O2`
/// THEN it exits 0 and prints `true` and `false`
///
/// `==` on two pairs of 100 000-cell enum lists loops on the tail.
#[test]
fn equal_enum_lists_should_compare_in_a_small_stack() {
    assert_small_stack_prints_at_both("enumeq", "true\nfalse\n");
}

/// GIVEN the `deeppair` program, which compares and drops two pairs of 100 000-deep `Expr`s,
/// deep through the inline field of a generic enum
/// WHEN it runs under a 256 KiB stack, with and without `-O2`
/// THEN it exits 0 and prints `true` and `false`
///
/// `==` and the drop walk the inline field of a generic enum in place.
#[test]
fn deep_inline_links_should_compare_and_free_in_a_small_stack() {
    assert_small_stack_prints_at_both("deeppair", "true\nfalse\n");
}

/// GIVEN the `deepchain2` program, which compares and drops two pairs of 100 000-deep `Chain`s
/// (a `Chain` is an `Option`-shaped enum that holds itself)
/// WHEN it runs under a 256 KiB stack, with and without `-O2`
/// THEN it exits 0 and prints `true` and `false`
///
/// `==` and the drop of an enum that is the pointer to its box loop on the box in one frame.
#[test]
fn option_shaped_chains_should_compare_and_free_in_a_small_stack() {
    assert_small_stack_prints_at_both("deepchain2", "true\nfalse\n");
}

/// GIVEN the `dropleft` program, which builds a 100 000-deep boxed struct tree through `_l`, and
/// one that alternates `_l` and `_r`
/// WHEN it runs under a 256 KiB stack, with and without `-O2`
/// THEN it exits 0 and prints `done`
#[test]
fn class_drop_should_free_trees_deep_through_any_own_field_in_a_small_stack() {
    assert_small_stack_prints_at_both("dropleft", "done\n");
}

/// GIVEN the `eqleft` program, which compares three pairs of left-deep trees of 100 000 nodes
/// WHEN it runs under a 256 KiB stack, with and without `-O2`
/// THEN it exits 0 and prints `true`, `false` and `false`
///
/// `==` keeps the first fields it still has to compare on the heap, not on the stack.
#[test]
fn left_deep_enums_should_compare_in_a_small_stack() {
    assert_small_stack_prints_at_both("eqleft", "true\nfalse\nfalse\n");
}

/// GIVEN the `eqorder` program, whose two enum pairs differ in their first fields. A later field
/// holds a 20 000-deep boxed struct chain
/// WHEN it runs under a 256 KiB stack, with and without `-O2`
/// THEN it exits 0 and prints `false` twice
///
/// `==` compares the fields in order and finds the first mismatch before it compares the chains,
/// whose `==` would overflow.
#[test]
fn enum_eq_should_stop_at_the_first_mismatch_in_a_small_stack() {
    assert_small_stack_prints_at_both("eqorder", "false\nfalse\n");
}

/// How deep the values of the `show` programs are.
const SHOW_DEPTH: usize = 1_000_000;

/// Runs `<name>.sisu` under the small stack at both levels and checks that it prints `text`, the
/// value's text, and then `done`. Each text is 9 to 20 MB, and the test builds it from the depth.
fn assert_deep_value_prints(name: &str, text: &str) {
    assert_small_stack_prints_at_both(name, &format!("{text}\ndone\n"));
}

/// GIVEN the `showright` program, which builds a right-deep list of 1,000,000 cells
/// WHEN it runs `print(e)` and then `print("done")` under a 256 KiB stack, with and without `-O2`
/// THEN it exits 0 and prints `Cons(7, ` 1,000,000 times, `Nil`, 1,000,000 `)` and `done`
///
/// The `show` helper loops on the last link and counts the `)` it owes, not in a frame each. One
/// test for each shape of `printing_deep_values_should_fit_a_small_stack`, so that they run
/// at once.
#[test]
fn printing_a_right_deep_list_should_fit_a_small_stack() {
    let text = "Cons(7, ".repeat(SHOW_DEPTH) + "Nil" + &")".repeat(SHOW_DEPTH);
    assert_deep_value_prints("showright", &text);
}

/// GIVEN the `showleft` program, which builds a left-deep tree of 1,000,000 nodes
/// WHEN it runs `print(e)` and then `print("done")` under a 256 KiB stack, with and without `-O2`
/// THEN it exits 0 and prints `Node(` 1,000,000 times, `Leaf`, 1,000,000 `, Leaf)` and `done`
///
/// The helper keeps the places of the first fields on the heap.
#[test]
fn printing_a_left_deep_tree_should_fit_a_small_stack() {
    let text = "Node(".repeat(SHOW_DEPTH) + "Leaf" + &", Leaf)".repeat(SHOW_DEPTH);
    assert_deep_value_prints("showleft", &text);
}

/// GIVEN the `showmutual` program, which builds a chain of 1,000,000 levels of each of two enums
/// that hold each other
/// WHEN it runs `print(e)` and then `print("done")` under a 256 KiB stack, with and without `-O2`
/// THEN it exits 0 and prints `ToA(ToB(7, ` 1,000,000 times, `End`, 1,000,000 `))` and `done`
///
/// The helper steps from one enum to the other in one frame.
#[test]
fn printing_two_enums_that_hold_each_other_should_fit_a_small_stack() {
    let text = "ToA(ToB(7, ".repeat(SHOW_DEPTH) + "End" + &"))".repeat(SHOW_DEPTH);
    assert_deep_value_prints("showmutual", &text);
}

/// GIVEN the `showinline` program, which builds a chain of 1,000,000 `Pair`s, deep through the
/// inline second field of `Both`
/// WHEN it runs `print(e)` and then `print("done")` under a 256 KiB stack, with and without `-O2`
/// THEN it exits 0 and prints `Pair(Both(Lit(7), ` 1,000,000 times, `Lit(7)`, 1,000,000 `))` and
/// `done`
///
/// The helper walks an inline link in place.
#[test]
fn printing_an_inline_link_should_fit_a_small_stack() {
    let text = "Pair(Both(Lit(7), ".repeat(SHOW_DEPTH) + "Lit(7)" + &"))".repeat(SHOW_DEPTH);
    assert_deep_value_prints("showinline", &text);
}

/// GIVEN the `showoptionallink` program, which builds a chain of 1,000,000 `Pair`s, deep through
/// an inline field of type `Expr??`
/// WHEN it prints the chain, compares it with an equal chain and drops it under a 256 KiB stack,
/// with and without `-O2`
/// THEN it exits 0 and prints `Pair(Both(` 1,000,000 times, `Lit(7)`, 1,000,000 `))`, `true` and
/// `done`
///
/// A link under more than one `?` is walked in place, as a link under one is: printing, `==` and
/// the drop each loop on it.
#[test]
fn printing_an_inline_link_under_two_optionals_should_fit_a_small_stack() {
    let text = "Pair(Both(".repeat(SHOW_DEPTH) + "Lit(7)" + &"))".repeat(SHOW_DEPTH);
    assert_small_stack_prints_at_both("showoptionallink", &format!("{text}\ntrue\ndone\n"));
}

/// GIVEN the `dropmutual` program, which builds 100 000 pairs of mutually recursive structs.
/// It also builds 30 000 triples of mutually recursive structs
/// WHEN it runs under a 256 KiB stack, with and without `-O2`
/// THEN it exits 0 and prints 100000 and 30000
///
/// The drop frees the boxes of the structs in a cycle from pending lists, not by recursion.
#[test]
fn class_drop_should_free_chains_of_classes_that_hold_each_other_in_a_small_stack() {
    assert_small_stack_prints_at_both("dropmutual", "100000\n30000\n");
}

/// GIVEN the `dropoptional` program, which builds a list of 100 000 nodes through a field of
/// type `Node??`, the last link `Some(None)`
/// WHEN it runs under a 256 KiB stack, with and without `-O2`
/// THEN it exits 0 and prints 100000
///
/// The drop follows a field with more than one `?` in a loop, as it follows `Node?`.
#[test]
fn nested_optional_link_should_free_a_long_list_in_a_small_stack() {
    assert_small_stack_prints_at_both("dropoptional", "100000\n");
}

/// GIVEN the `dropmutualoptional` program, which builds 100 000 pairs of mutually recursive
/// structs through `A??` and `B??` fields
/// WHEN it runs under a 256 KiB stack, with and without `-O2`
/// THEN it exits 0 and prints 100000
///
/// The drop of a cycle of structs frees the boxes from pending lists, whatever the number of
/// `?` of the fields that link them.
#[test]
fn nested_optional_links_between_classes_should_free_in_a_small_stack() {
    assert_small_stack_prints_at_both("dropmutualoptional", "100000\n");
}

/// GIVEN the `eqtrail` program, which compares two pairs of left-deep values of 100 000 nodes
/// whose links are followed by an `i64` field
/// WHEN it runs under a 256 KiB stack, with and without `-O2`
/// THEN it exits 0 and prints `true` and `false`
///
/// `==` keeps a link that has a field after it on the heap, not on the stack.
#[test]
fn enums_with_a_field_after_the_link_should_compare_in_a_small_stack() {
    assert_small_stack_prints_at_both("eqtrail", "true\nfalse\n");
}

/// GIVEN the `deepchain` program, which holds 500 000 objects each in an array of the one before
/// WHEN it runs under a 256 KiB stack, with and without `-O2`
/// THEN it prints 500000
/// AND it exits 0
///
/// The drop of an array counts the drop depth and defers its block at the limit, so a chain
/// through arrays needs no frame for each object. The control that still overflows is
/// `tail_calls_should_overflow_the_small_stack_without_optimization`.
#[test]
fn deepchain_should_drop_in_a_small_stack() {
    assert_small_stack_prints_at_both("deepchain", "500000\n");
}

/// GIVEN the `deepchain` program, which holds 500 000 objects each in an array of the one before
/// WHEN it is built with `--rc-checks`, with and without `-O2`, and runs under a 256 KiB stack
/// THEN it exits 0
/// AND it prints no `live objects at exit` line on standard error
#[test]
fn deepchain_should_free_every_object_before_exit() {
    assert_small_stack_checks_at_both("deepchain", "500000\n");
}

/// GIVEN a program that builds a chain of 300000 objects through a field of type `[A]` and then
/// prints 1
/// WHEN it is built with `--rc-checks`, with and without `-O2`, and runs under a 256 KiB stack
/// THEN it prints `1`
/// AND it exits 0
#[test]
fn chain_through_an_array_should_drop_in_a_small_stack() {
    assert_small_stack_checks_at_both("chainarray", "1\n");
}

/// GIVEN a program that builds a chain of 300000 objects through a field of type `[A?]` and then
/// prints 1
/// WHEN it is built with `--rc-checks`, with and without `-O2`, and runs under a 256 KiB stack
/// THEN it prints `1`
/// AND it exits 0
#[test]
fn chain_through_optional_elements_should_drop_in_a_small_stack() {
    assert_small_stack_checks_at_both("chainoptarray", "1\n");
}

/// GIVEN a program that builds a chain of 300000 objects through a field of type `[[A]]` and then
/// prints 1
/// WHEN it is built with `--rc-checks`, with and without `-O2`, and runs under a 256 KiB stack
/// THEN it prints `1`
/// AND it exits 0
#[test]
fn chain_through_nested_arrays_should_drop_in_a_small_stack() {
    assert_small_stack_checks_at_both("chainnested", "1\n");
}

/// GIVEN a program that builds a chain of 300000 objects through a field of enum
/// `Link { End, To(A) }`, with no box, and then prints 1
/// WHEN it is built with `--rc-checks`, with and without `-O2`, and runs under a 256 KiB stack
/// THEN it prints `1`
/// AND it exits 0
#[test]
fn chain_through_an_inline_enum_should_drop_in_a_small_stack() {
    assert_small_stack_checks_at_both("chaininline", "1\n");
}

/// GIVEN a program that builds a chain of 300000 objects through a field of the generic enum
/// `Box<N> { Empty, Full(N) }` and then prints 1
/// WHEN it is built with `--rc-checks`, with and without `-O2`, and runs under a 256 KiB stack
/// THEN it prints `1`
/// AND it exits 0
#[test]
fn chain_through_a_generic_enum_should_drop_in_a_small_stack() {
    assert_small_stack_checks_at_both("chaingeneric", "1\n");
}

/// GIVEN a program that builds a chain of 300000 objects through a field of the boxed enum
/// `L { Nil, Cons(A?, L) }` and then prints 1
/// WHEN it is built with `--rc-checks`, with and without `-O2`, and runs under a 256 KiB stack
/// THEN it prints `1`
/// AND it exits 0
#[test]
fn chain_through_a_boxed_enum_should_drop_in_a_small_stack() {
    assert_small_stack_checks_at_both("chainboxed", "1\n");
}

/// GIVEN a program that builds a chain of 300000 values through `struct A { _b: B? }` and
/// `struct B { _a: [A] }` and then prints 1
/// WHEN it is built with `--rc-checks`, with and without `-O2`, and runs under a 256 KiB stack
/// THEN it prints `1`
/// AND it exits 0
#[test]
fn chain_through_two_classes_and_an_array_should_drop_in_a_small_stack() {
    assert_small_stack_checks_at_both("chainmutual", "1\n");
}

/// GIVEN a program that builds a chain of 300000 nodes through `enum Tree { Leaf, Node([Tree]) }`,
/// with no struct, and then prints 1
/// WHEN it is built with `--rc-checks`, with and without `-O2`, and runs under a 256 KiB stack
/// THEN it prints `1`
/// AND it exits 0
#[test]
fn enum_tree_through_arrays_should_drop_in_a_small_stack() {
    assert_small_stack_checks_at_both("chaintree", "1\n");
}

/// GIVEN a program that builds a chain of 300000 objects through a field `[Second]`, with
/// `enum First { End, Next(Second), Hold(A) }` and `enum Second { Back(First) }`, and then prints 1
/// WHEN it is built with `--rc-checks`, with and without `-O2`, and runs under a 256 KiB stack
/// THEN it prints `1`
/// AND it exits 0
#[test]
fn chain_through_an_enum_component_should_drop_in_a_small_stack() {
    assert_small_stack_checks_at_both("chaincomponent", "1\n");
}

/// GIVEN a program that builds an array of 1000 elements, each a chain of 1000 objects through
/// fields of type `[A]`, and then prints 1
/// WHEN it is built with `--rc-checks`, with and without `-O2`, and runs under a 256 KiB stack
/// THEN it prints `1`
/// AND it exits 0 with no `live objects at exit` line on standard error
#[test]
fn wide_tree_should_free_each_deferred_block() {
    assert_small_stack_checks_at_both("widetree", "1\n");
}

/// GIVEN a program that drops a chain of 300000 objects through fields of type `[A]` by assigning
/// a new value to its only local, and then builds and drops a second such chain
/// WHEN it is built with `--rc-checks` and runs under a 256 KiB stack
/// THEN it exits 0 with no `live objects at exit` line on standard error
#[test]
fn deferred_drops_should_be_freed_before_exit() {
    assert_small_stack_checks_at_both("chaintwice", "1\n");
}

/// GIVEN 200 enums `E0` ... `E199`, where `Ek` has the variants `End` and `To(E(k+1))`
/// AND `E199` has the variant `To(A)`, and struct `A` has a field of type `E0`
/// AND a program that builds a chain of 300000 objects of `A` and then prints 1
/// WHEN it is built with `--rc-checks`, with and without `-O2`, and runs under a 256 KiB stack
/// THEN it prints `1`
/// AND it exits 0
#[test]
fn chain_through_nested_inline_enums_should_drop_in_a_small_stack() {
    assert_small_stack_checks_at_both("nestedenums", "1\n");
}

/// GIVEN a program with `struct W<T> { _v: [T] }` and `struct N { _next: W<N>? }` that builds a
/// chain of 300000 values of `N` and then prints 1
/// WHEN it is built with `--rc-checks`, with and without `-O2`, and runs under a 256 KiB stack
/// THEN it prints `1`
/// AND it exits 0
#[test]
fn generic_class_through_an_array_should_drop_in_a_small_stack() {
    assert_small_stack_checks_at_both("chainwrapped", "1\n");
}

/// GIVEN a program that, in a loop of 3 runs, puts a chain of 300000 objects through `[A]` in
/// `xs[0]` of an array and then replaces it
/// WHEN it is built with `--rc-checks`, with and without `-O2`, and runs under a 256 KiB stack
/// THEN it prints `1`
/// AND it exits 0 with no `live objects at exit` line on standard error
#[test]
fn repeated_deep_drops_should_free_every_object() {
    assert_small_stack_checks_at_both("chainrepeat", "1\n");
}

/// GIVEN the `anychain` program, which builds a chain of 300 000 enum values, each in an
///   `any Display` box that the next one holds
/// WHEN it runs under a 256 KiB stack, with and without `-O2`, built with `--rc-checks`
/// THEN it exits 0, prints `1` and frees every object
#[test]
fn chain_through_an_any_box_should_drop_in_a_small_stack() {
    assert_small_stack_checks_at_both("anychain", "1\n");
}

/// GIVEN the `anychainoptional` program, which builds a chain of 300 000 enum values, each in an
///   optional `any Display` box that the next one holds
/// WHEN it runs under a 256 KiB stack, with and without `-O2`, built with `--rc-checks`
/// THEN it exits 0, prints `1` and frees every object
#[test]
fn chain_through_an_optional_any_box_should_drop_in_a_small_stack() {
    assert_small_stack_checks_at_both("anychainoptional", "1\n");
}

/// GIVEN the `anychaingeneric` program, which builds a chain of 300 000 `Wrap<any Display>` values,
///   each in a box that the next one holds
/// WHEN it runs under a 256 KiB stack, with and without `-O2`, built with `--rc-checks`
/// THEN it exits 0, prints `1` and frees every object
#[test]
fn chain_through_a_generic_enum_of_an_any_box_should_drop_in_a_small_stack() {
    assert_small_stack_checks_at_both("anychaingeneric", "1\n");
}

/// GIVEN the `showarray` program, which builds a chain of 100 000 enum values through arrays
/// AND prints the length of its text
/// WHEN it runs under a 256 KiB stack, with and without `-O2`
/// THEN it exits 0 and prints `500005`
#[test]
fn printing_a_chain_through_an_array_should_fit_a_small_stack() {
    assert_small_stack_prints_at_both("showarray", "500005\n");
}

/// GIVEN the `eqarray` program, which builds chains of 100 000 and 99 999 values through arrays
/// AND compares them with `==` and `contains`
/// WHEN it runs under a 256 KiB stack, with and without `-O2`
/// THEN it exits 0 and prints `true`, `false` and `true`
#[test]
fn equal_chains_through_an_array_should_compare_in_a_small_stack() {
    assert_small_stack_prints_at_both("eqarray", "true\nfalse\ntrue\n");
}

/// GIVEN the `anyshow` program, which builds a chain of 100 000 enum values through `any` boxes
/// AND prints the length of its text
/// WHEN it runs under a 256 KiB stack, with and without `-O2`
/// THEN it exits 0 and prints `600003`: 6 bytes for each link, and 3 for `End`
#[test]
fn printing_a_chain_through_an_any_box_should_fit_a_small_stack() {
    assert_small_stack_prints_at_both("anyshow", "600003\n");
}

/// GIVEN the `dbgarray` program, which runs `dbg` on a chain of 2 500 enum values, each in a
///   one-element array that the next one holds
/// WHEN it runs under a 256 KiB stack at `-O0`, with standard error in a file
/// THEN it exits 0 and prints `1`
/// AND the file holds the whole text, more than 100 MB
#[test]
fn dbg_of_a_chain_through_an_array_should_fit_a_small_stack() {
    let exe = compile_to_tmp(Path::new(PROGRAMS), "dbgarray", false, &[]);
    let text = exe.with_extension("text");
    let out = Command::new("sh")
        .args(["-c", r#"ulimit -c 0 && ulimit -s 256 && exec "$0" 2>"$1""#])
        .arg(&exe)
        .arg(&text)
        .output()
        .expect("sh starts");
    assert_eq!(out.status.code(), Some(0), "{:?}", out.status);
    assert_eq!(String::from_utf8_lossy(&out.stdout), "1\n");
    let bytes = fs::metadata(&text).expect("sh should make the file").len();
    fs::remove_file(&text).expect("the test should remove its file");
    assert!(bytes > 100_000_000, "the text has {bytes} bytes");
}

/// GIVEN the `deepshapes` program, with chains of 100 000 links through nested arrays
/// AND through optional elements, an array in a generic enum and an array in a box
/// WHEN it runs under a 256 KiB stack, with and without `-O2`
/// THEN it exits 0 and prints the text of the nested chain
/// AND `==` gives `true` for each shape, and each text has the length of its links
#[test]
fn chains_of_every_shape_should_print_and_compare_in_a_small_stack() {
    const LINKS: usize = 100_000;
    let nested = "N([[".repeat(LINKS) + "N([])" + &"]])".repeat(LINKS);
    let expected = format!("{nested}\ntrue\n500005\ntrue\n800004\ntrue\n500003\n");
    assert_small_stack_prints_at_both("deepshapes", &expected);
}

/// GIVEN `struct Node { v: i64; next: Node? }` and a list of 1 000 000 nodes built in a loop
/// WHEN the list leaves its scope under a 256 KiB stack, with and without `-O2`, and with
/// `--rc-checks`
/// THEN it prints `done`, exits 0 and leaves no live object
#[test]
fn struct_chain_should_free_in_a_small_stack() {
    assert_small_stack_prints_at_both("structchain", "done\n");
    assert_small_stack_checks_at_both("structchain", "done\n");
}

/// GIVEN a loop building a chain of 100 000 closures, each capturing the closure before it
/// WHEN the chain drops under a 256 KiB stack, with and without `-O2`, and with `--rc-checks`
/// THEN it prints `done`, exits 0 and leaves no live object
#[test]
fn closure_chain_should_drop_in_bounded_stack() {
    assert_small_stack_prints_at_both("closure_chain", "done\n");
    assert_small_stack_checks_at_both("closure_chain", "done\n");
}

/// GIVEN a capturing closure and a capture-free closure used across two codegen units
/// WHEN `sisu run --codegen-units 2` builds and runs the program
/// THEN it links cleanly and prints the expected values
#[test]
fn closures_should_link_across_codegen_units() {
    let source = r#"
fn make_adder(n: i64) -> (i64) -> i64 {
    let label = "add"
    x => x + n + label.len()
}

fn call_it(f: (i64) -> i64, x: i64) -> i64 {
    f(x)
}

fn main() {
    let a = make_adder(10)
    let b = make_adder(20)
    let c: (i64) -> i64 = x => x * 2
    print(call_it(a, 5))
    print(call_it(b, 5))
    print(call_it(c, 5))
}
"#;
    let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .args(["run", "--no-cache", "--codegen-units", "2", "-e", source])
        .output()
        .expect("sisu starts");
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), "18\n28\n10\n");

    let inline_source = r#"
@inline
fn make_inline_adder(n: i64) -> (i64) -> i64 {
    let label = (read_line() ?? "ok") + "!"
    x => x + n + label.len()
}

@noinline
fn call_inline(f: (i64) -> i64, x: i64) -> i64 {
    f(x)
}

fn main() {
    let a = make_inline_adder(10)
    let b = make_inline_adder(20)
    print(call_inline(a, 5))
    print(call_inline(b, 5))
}
"#;
    let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .stdin(Stdio::null())
        .args([
            "run",
            "--no-cache",
            "-O2",
            "--codegen-units",
            "2",
            "-e",
            inline_source,
        ])
        .output()
        .expect("sisu starts");
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), "18\n28\n");
}

/// GIVEN `struct S { e: E }` with `enum E { A(s: S); B }` and two equal values of 100 000 levels
/// WHEN they are compared, one is printed, and both leave their scope under a 256 KiB stack, with
/// and without `-O2`, and with `--rc-checks`
/// THEN it prints `true`, the value and `done`, exits 0 and leaves no live object
#[test]
fn mixed_cycle_should_compare_print_and_free_in_a_small_stack() {
    const LEVELS: usize = 100_000;
    let text = "S(e: A(s: ".repeat(LEVELS) + "S(e: B)" + &"))".repeat(LEVELS);
    let expected = format!("true\n{text}\ndone\n");
    assert_small_stack_prints_at_both("mixedcycle", &expected);
    assert_small_stack_checks_at_both("mixedcycle", &expected);
}

/// GIVEN the `structorder` program, with a loop over a struct field of a struct and an element.
/// The loop copies the struct, writes its field, and copies it again.
/// WHEN it runs, built with `-O2` and without
/// THEN each first copy has the old value and each second copy has the new one. So no tag lets
/// LLVM move the store past a load.
#[test]
fn struct_path_should_keep_its_order_at_o2() {
    let mut expected = String::new();
    for i in 1..4 {
        writeln!(expected, "{}\n{i}\n{}\n{}", i - 1, (i - 1) * 10, i * 10)
            .expect("writing to a `String` should succeed");
    }
    assert_small_stack_prints_at_both("structorder", &expected);
}

/// Runs `<name>.sisu` at `-O2` under the small stack and checks that it exits 0 and prints
/// `expected`.
fn assert_small_stack_prints_at_o2(name: &str, expected: &str) {
    let out = run_in_small_stack_at(name, true, &[]);
    assert_eq!(out.status.code(), Some(0), "{:?}", out.status);
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        expected,
        "stdout should match"
    );
}

/// GIVEN the `tailfresh` program, with 100 000 tail calls that each pass a fresh string
/// WHEN it is built with `-O2` and runs under a 256 KiB stack
/// THEN it exits 0 and prints 100000
///
/// The tail rule: `walk` owns the fresh string it hands itself, so the caller releases nothing
/// after the call, and `-O2` makes 100 000 tail calls a loop.
#[test]
fn tail_call_with_a_fresh_string_should_run_in_a_small_stack() {
    assert_small_stack_prints_at_o2("tailfresh", "100000\n");
}

/// GIVEN the `tailpass` program, whose tail call passes a borrowed string on
/// WHEN it is built with `-O2` and runs under a 256 KiB stack
/// THEN it exits 0 and prints 2
///
/// `walk` passes its borrowed string on as it is, so its tail call stays a tail call.
#[test]
fn tail_call_with_a_borrowed_string_should_run_in_a_small_stack() {
    assert_small_stack_prints_at_o2("tailpass", "2\n");
}

/// GIVEN the `tailreturns` program, whose twelve functions each make 100 000 tail calls
/// AND each call returns an aggregate: an array, a string or an optional
/// AND the results join through `match`, `else if`, a nested `if`, a method or a nested scope
/// AND two functions have ten `else if` arms or ten nested `if`s
/// WHEN it is built with `-O2` and runs under a 256 KiB stack
/// THEN it exits 0 and prints each result
#[test]
fn tail_call_returning_an_aggregate_should_run_in_a_small_stack() {
    assert_small_stack_prints_at_o2("tailreturns", "2\n3\n2\n2\n2\n2\n2\n2\n2\n2\n2\n2\n");
}

/// GIVEN the `tail_match_walk` program, which builds a 100 000-node owned enum tree iteratively
/// AND walks it tail-recursively while returning a moved `string` from `Leaf(s)`
/// WHEN it is built with `-O2` and runs under a 256 KiB stack
/// THEN it exits 0 and prints `done`
#[test]
fn tail_match_walk_should_run_in_small_stack_at_o2() {
    assert_small_stack_prints_at_o2("tail_match_walk", "done\n");
}

/// GIVEN the `tailpass` program with 100 000 nested calls
/// WHEN it is built without `-O2` and runs under a 256 KiB stack
/// THEN it dies by signal 11 and prints nothing
///
/// The control for the two tail-call tests: without `-O2`, no call is a tail call, and 100 000
/// frames overflow the same stack.
#[test]
fn tail_calls_should_overflow_the_small_stack_without_optimization() {
    let out = run_in_small_stack("tailpass");
    assert_eq!(out.status.signal(), Some(11), "{:?}", out.status);
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
}

/// GIVEN the `binary_trees` program, whose struct `Node` has the fields `left: Node?` and
/// `right: Node?`
/// WHEN it is built with `-O2` and its IR is printed
/// THEN the module after `-O2` names neither the drop-depth global nor a function of the
/// deferred queue
#[test]
fn binary_trees_should_name_no_drop_depth_at_o2() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../bench/binary_trees");
    let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .current_dir(&dir)
        .args(["build", "-O2", "--emit", "ir", "main.sisu"])
        .output()
        .expect("sisu starts");
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let ir = String::from_utf8_lossy(&out.stdout);
    let (_, after) = ir
        .split_once("\n; after default<O2>\n")
        .expect("the IR should have a `; after default<O2>` line");
    for unwanted in ["sisu_rc.depth", "sisu_drop_"] {
        assert!(
            !after.contains(unwanted),
            "{unwanted:?} in the IR after -O2"
        );
    }
}

/// Writes `source` to `<CARGO_TARGET_TMPDIR>/<name>.sisu` and compiles it from there, at
/// `-O2` if `o2`.
fn compile_tmp(name: &str, source: &str, o2: bool) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    fs::write(dir.join(format!("{name}.sisu")), source).expect("writes");
    compile_to_tmp(dir, name, o2, &[])
}

/// `compile_tmp` with `support::VALGRIND_FLAGS`, for a build that `support::Invocation::run`
/// runs under Valgrind.
fn compile_tmp_for_valgrind(name: &str, source: &str, o2: bool) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    fs::write(dir.join(format!("{name}.sisu")), source).expect("writes");
    compile_to_tmp(dir, name, o2, support::VALGRIND_FLAGS)
}

/// One test per row, `panic_cases::<name>`: `name => (source, position and message)`. The program
/// `source`, built as `<name>.sisu` at both optimization levels, prints nothing and panics there.
macro_rules! panic_cases {
    ($($name:ident => $case:expr,)*) => {
        mod panic_cases {
            use super::*;
            $(
                #[test]
                fn $name() {
                    let name = stringify!($name);
                    let (source, position_and_message) = $case;
                    for o2 in [false, true] {
                        let out = Command::new(compile_tmp(name, &source, o2))
                            .output()
                            .expect("the program starts");
                        assert_panics(
                            &out,
                            "",
                            &format!("sisu: panic at {name}.sisu:{position_and_message}\n"),
                        );
                    }
                }
            )*
        }
    };
}

panic_cases! {
    sub_overflow => (
        format!("fn main() {{\n{MIN}\n    print(min - 1)\n}}\n"),
        "3:11: integer overflow",
    ),
    mul_overflow => (
        format!("fn main() {{\n{MAX}\n    print(big * 2)\n}}\n"),
        "3:11: integer overflow",
    ),
    neg_overflow => (
        format!("fn main() {{\n{MIN}\n    print(-min)\n}}\n"),
        "3:11: integer overflow",
    ),
    rem_zero => (
        "fn main() {\n    let z = 0\n    print(7 % z)\n}\n",
        "3:11: division by zero",
    ),
    rem_overflow => (
        format!("fn main() {{\n{MIN}\n    print(min % -1)\n}}\n"),
        "3:11: integer overflow",
    ),
    compound_overflow => (
        "fn main() {\n    let mut x = 9_223_372_036_854_775_807\n    x += 1\n    print(x)\n}\n",
        "3:5: integer overflow",
    ),
    u8_add => print_case("let a: u8 = 255", "a + 1", "integer overflow"),
    u8_sub => print_case("let a: u8 = 0", "a - 1", "integer overflow"),
    u8_mul => print_case("let a: u8 = 16", "a * a", "integer overflow"),
    u8_div_zero => print_case("let a: u8 = 0", "7 / a", "division by zero"),
    sum_overflow => sum_case("9_223_372_036_854_775_807, 1"),
    // The total fits, but the running sum overflows at the second element.
    sum_overflow_midway => sum_case("9_223_372_036_854_775_807, 1, -1"),
    bounds_at_length => bounds_case("5", "index 5 out of bounds for length 5"),
    bounds_above => bounds_case("7", "index 7 out of bounds for length 5"),
    bounds_negative => bounds_case("-1", "index -1 out of bounds for length 5"),
    write_bounds => write_bounds_case(),
    append_bounds => append_bounds_case(),
    length_negative => (
        "fn main() {\n    let n = -1\n    let xs = [0; n]\n    print(xs.len())\n}\n",
        "3:18: array length is negative",
    ),
    counted_length_negative => (
        "fn main() {\n    let n = -1\n    let xs = [\"x\"; n]\n    print(xs.len())\n}\n",
        "3:20: array length is negative",
    ),
    // 24 + 9_223_372_036_854_775_783 bytes is exactly `i64::MAX`, above the largest
    // size that rounds up to the alignment of 8 within it.
    length_too_large => fill_case("false", "9_223_372_036_854_775_783", 22),
    // The smallest length past `largest_array_should_reach_the_allocator_and_abort`'s: 24 +
    // 9_223_372_036_854_775_777 is `i64::MAX - 6`, which rounds up to 2^63.
    one_too_large => fill_case("false", "9_223_372_036_854_775_777", 22),
    // 2^62 * 8 bytes overflows the multiply.
    length_overflows => fill_case("0", "4_611_686_018_427_387_904", 18),
    // (2^61 - 1) * 8 bytes is 2^64 - 8, which fits; adding the 24-byte header wraps.
    header_overflows => fill_case("0", "2_305_843_009_213_693_951", 18),
}

/// A `panic_cases` row for `grid[0][9] = true`: the inner index is checked at its own level,
/// after the outer one.
fn write_bounds_case() -> (String, String) {
    (
        "fn main() {\n    let mut grid = [[false, false, false]]\n    grid[0][9] = true\n    print(grid[0][0])\n}\n"
            .to_string(),
        "3:13: index 9 out of bounds for length 3".to_string(),
    )
}

/// A `panic_cases` row for `names[i] += say()` with `i` past the end: the append reads the
/// element's slot, bounds-checked, before `say()` runs. `say` would print, so the empty stdout
/// `panic_cases` expects shows the panic comes first.
fn append_bounds_case() -> (String, String) {
    (
        "fn say() -> string {\n    print(\"said\")\n    \"x\"\n}\nfn main() {\n    let mut names = [\"a\", \"b\"]\n    let i = 3\n    names[i] += say()\n    print(names[0])\n}\n"
            .to_string(),
        "8:11: index 3 out of bounds for length 2".to_string(),
    )
}

/// A `panic_cases` row whose panic is at `print(<expr>)` on line 3, column 11.
fn print_case(binding: &str, expr: &str, message: &str) -> (String, String) {
    (
        format!("fn main() {{\n    {binding}\n    print({expr})\n}}\n"),
        format!("3:11: {message}"),
    )
}

/// A `panic_cases` row whose `xs.sum()`, over the elements `elements`, overflows.
fn sum_case(elements: &str) -> (String, String) {
    print_case(
        &format!("let xs = [{elements}]"),
        "xs.sum()",
        "integer overflow",
    )
}

/// A `panic_cases` row for `[value; len]` on line 2, whose panic is at `len`, in column `col`.
fn fill_case(value: &str, len: &str, col: usize) -> (String, String) {
    (
        format!("fn main() {{\n    let xs = [{value}; {len}]\n    print(xs.len())\n}}\n"),
        format!("2:{col}: array is too large"),
    )
}

/// GIVEN a program that makes the largest array that the size checks allow
/// WHEN it is built and run with mimalloc (`-O0` and `-O2`) and with `--allocator system`
///   for both `[false; ...]` (`sisu_alloc_zeroed`) and `[true; ...]` (`sisu_alloc_fast`)
/// THEN it dies by signal 6 and its first stderr line says that the allocation of
/// 9223372036854775800 bytes failed
///
/// The largest block the size checks allow, `i64::MAX` rounded down to alignment 8, passes the
/// size check and reaches the allocator. Both `sisu_alloc_fast` and `sisu_alloc_zeroed` archives
/// call `alloc_oom`, which writes the out-of-memory message to stderr and aborts. The loop keeps
/// the allocation live at `-O2`.
#[test]
fn largest_array_should_reach_the_allocator_and_abort() {
    // 24 + 9_223_372_036_854_775_776 bytes is 9_223_372_036_854_775_800.
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    for (label, filler) in [("zeroed", "false"), ("nonzero", "true")] {
        let source = format!(
            "fn main() {{\n    let xs = [{filler}; 9_223_372_036_854_775_776]\n    let mut k = 0\n    for x in xs {{ if x {{ k += 1 }} }}\n    print(k)\n}}\n"
        );
        let name = format!("largest_array_{label}_system");
        fs::write(dir.join(format!("{name}.sisu")), &source).expect("writes");
        let system = dir.join(&name);
        support::compile(dir, &name, &system, &["--allocator", "system"]);
        for exe in [
            compile_tmp(&format!("largest_array_{label}"), &source, false),
            compile_tmp(&format!("largest_array_{label}"), &source, true),
            system,
        ] {
            let out = Command::new(exe).output().expect("the program starts");
            assert_eq!(out.status.signal(), Some(6), "{label}: {:?}", out.status);
            // A backtrace note may follow, depending on `RUST_BACKTRACE`.
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert_eq!(
                stderr.lines().next(),
                Some("memory allocation of 9223372036854775800 bytes failed"),
                "{label}: {stderr}"
            );
        }
    }
}

/// GIVEN a program built by default and a program built with `--allocator system`
/// WHEN each runs with `MIMALLOC_VERBOSE=1`
/// THEN both exit 0 and print 1
/// AND only the default build writes `mimalloc:` lines to stderr
#[test]
fn allocator_flag_should_pick_the_runtime_archive() {
    let source = "fn main() {\n    print(1)\n}\n";
    let default = compile_tmp("allocator_default", source, false);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let system = dir.join("allocator_system");
    support::compile(
        dir,
        "allocator_default",
        &system,
        &["--allocator", "system"],
    );
    for (exe, mimalloc) in [(default, true), (system, false)] {
        let out = Command::new(&exe)
            .env("MIMALLOC_VERBOSE", "1")
            .output()
            .expect("the program starts");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(0), "{}: {stderr}", exe.display());
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "1\n",
            "{}",
            exe.display()
        );
        assert_eq!(
            stderr.contains("mimalloc:"),
            mimalloc,
            "{}: {stderr}",
            exe.display()
        );
    }
}

/// What the runtime prints when a `print` cannot write to standard output.
const STDOUT_WRITE_PANIC: &str =
    "sisu: panic: standard output could not be written: No space left on device (os error 28)\n";

/// GIVEN a program that prints an `i64` or a `bool`
/// AND standard output is `/dev/full`
/// WHEN it is built and run, with and without `-O2`
/// THEN it exits 101 and writes only the Sisu panic line about standard output to stderr
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "writes to /dev/full, which only Linux has"
)]
fn print_should_panic_with_exit_101_when_stdout_is_full() {
    for (name, arg) in [("print_full_int", "1"), ("print_full_bool", "true")] {
        let source = format!("fn main() {{\n    print({arg})\n}}\n");
        for o2 in [false, true] {
            let full = File::options()
                .write(true)
                .open("/dev/full")
                .expect("/dev/full exists on Linux");
            let out = Command::new(compile_tmp(name, &source, o2))
                .stdout(full)
                .output()
                .expect("the program starts");
            assert_eq!(out.status.code(), Some(101), "{name}: {:?}", out.status);
            assert_eq!(String::from_utf8_lossy(&out.stderr), STDOUT_WRITE_PANIC);
        }
    }
}

/// A pipe whose read end is closed: a write to the other end raises SIGPIPE.
fn broken_pipe() -> std::io::PipeWriter {
    let (reader, writer) = std::io::pipe().expect("creates a pipe");
    drop(reader);
    writer
}

/// GIVEN a program that panics on an index out of bounds
/// AND standard error is a pipe with no reader
/// WHEN it is built and run, with and without `-O2`
/// THEN it exits 101
///
/// A Sisu panic whose stderr has no reader still exits 101: the runtime ignores SIGPIPE
/// before it writes the panic line. This runs a compiled program, because the libtest child
/// of a runtime unit test starts with SIGPIPE ignored already.
#[test]
fn panic_should_exit_101_when_stderr_is_a_closed_pipe() {
    let source = "fn main() {\n    let xs = [1, 2]\n    let i = 2\n    print(xs[i])\n}\n";
    for o2 in [false, true] {
        let status = Command::new(compile_tmp("panic_closed_stderr", source, o2))
            .stderr(broken_pipe())
            .status()
            .expect("the program starts");
        assert_eq!(status.code(), Some(101), "{status:?}");
    }
}

/// GIVEN a program that prints 1
/// AND standard output is a pipe with no reader
/// WHEN it is built and run, with and without `-O2`
/// THEN it dies by signal 13
///
/// Standard output with no reader keeps the default SIGPIPE action: the program dies by
/// signal 13, as a C program does.
#[test]
fn print_should_die_by_sigpipe_when_stdout_is_a_closed_pipe() {
    let source = "fn main() {\n    print(1)\n}\n";
    for o2 in [false, true] {
        let status = Command::new(compile_tmp("print_closed_stdout", source, o2))
            .stdout(broken_pipe())
            .status()
            .expect("the program starts");
        assert_eq!(status.signal(), Some(13), "{status:?}");
    }
}

/// Runs `exe` with standard output and standard error both writing to one pipe and returns
/// what arrived, in order, with the exit status.
fn run_with_merged_output(exe: &Path) -> (std::process::ExitStatus, String) {
    use std::io::Read;
    let (mut reader, writer) = std::io::pipe().expect("creates a pipe");
    let mut command = Command::new(exe);
    command
        .stdout(writer.try_clone().expect("clones the pipe"))
        .stderr(writer);
    let mut child = command.spawn().expect("the program starts");
    // The command holds the last write ends; drop them so the read ends at EOF.
    drop(command);
    let mut merged = String::new();
    reader.read_to_string(&mut merged).expect("reads the pipe");
    (child.wait().expect("the program ends"), merged)
}

/// GIVEN a program that prints 1 and `true`, then reads an array past its end
/// WHEN it runs with standard output and standard error on one pipe, with and without `-O2`
/// THEN it exits 101
/// AND the pipe holds `1`, `true` and then the panic line, in that order
///
/// Buffered `print` lines come out before the panic line, in order.
#[test]
fn panic_should_flush_printed_lines_before_the_panic_line() {
    let source = "fn main() {\n    let xs = [1, 2]\n    let i = 2\n    print(1)\n    print(true)\n    print(xs[i])\n}\n";
    for o2 in [false, true] {
        let (status, merged) =
            run_with_merged_output(&compile_tmp("prints_then_panic", source, o2));
        assert_eq!(status.code(), Some(101), "{status:?}");
        let mut lines = merged.lines();
        assert_eq!(lines.next(), Some("1"), "{merged}");
        assert_eq!(lines.next(), Some("true"), "{merged}");
        let panic_line = lines.next().expect("a panic line follows");
        assert!(
            panic_line.starts_with("sisu: panic at ")
                && panic_line.ends_with(": index 2 out of bounds for length 2"),
            "{merged}"
        );
        assert_eq!(lines.next(), None, "{merged}");
    }
}

/// GIVEN a program that prints 1 and `true`, then calls `panic("x")`
/// WHEN it runs with standard output and standard error on one pipe, with and without `-O2`
/// THEN it exits 101
/// AND the pipe holds `1`, `true` and then the panic line, in that order
///
/// A `panic` call flushes the buffered `print` lines before its panic line, as a run-time
/// panic does.
#[test]
fn panic_call_should_flush_printed_lines_before_the_panic_line() {
    let source = "fn main() {\n    print(1)\n    print(true)\n    panic(\"x\")\n}\n";
    for o2 in [false, true] {
        let (status, merged) =
            run_with_merged_output(&compile_tmp("prints_then_panic_call", source, o2));
        assert_eq!(status.code(), Some(101), "{status:?}");
        assert_eq!(
            merged, "1\ntrue\nsisu: panic at prints_then_panic_call.sisu:4:5: x\n",
            "{merged}"
        );
    }
}

/// GIVEN a program that prints three values and ends normally
/// AND standard output is `/dev/full`
/// WHEN it is built and run, with and without `-O2`
/// THEN it exits 101 and writes only one panic line to stderr
///
/// Output is buffered: only the final flush at the end of `main` fails, and it ends the
/// program with the one panic line, not a second error when the process exits.
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "writes to /dev/full, which only Linux has"
)]
fn final_flush_should_panic_once_when_stdout_is_full() {
    let source = "fn main() {\n    print(1)\n    print(false)\n    print(3)\n}\n";
    for o2 in [false, true] {
        let full = File::options()
            .write(true)
            .open("/dev/full")
            .expect("/dev/full exists on Linux");
        let out = Command::new(compile_tmp("prints_then_full", source, o2))
            .stdout(full)
            .output()
            .expect("the program starts");
        assert_eq!(out.status.code(), Some(101), "{:?}", out.status);
        assert_eq!(String::from_utf8_lossy(&out.stderr), STDOUT_WRITE_PANIC);
    }
}

/// GIVEN a program whose only `print` is of a value whose written `to_string` gives ""
/// AND standard output is `/dev/full`
/// WHEN it is built and run, with and without `-O2`
/// THEN it exits 101 and writes only one panic line to stderr
///
/// The text has no piece, so the line end alone opens standard output. The newline must reach
/// the final flush, which fails.
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "writes to /dev/full, which only Linux has"
)]
fn printing_an_empty_text_should_panic_when_stdout_is_full() {
    let source = "struct Quiet {}\nextend Quiet: Display {\n    fn to_string(self) -> string { \"\" }\n}\nfn main() {\n    print(Quiet())\n}\n";
    for o2 in [false, true] {
        let full = File::options()
            .write(true)
            .open("/dev/full")
            .expect("/dev/full exists on Linux");
        let out = Command::new(compile_tmp("print_empty_full", source, o2))
            .stdout(full)
            .output()
            .expect("the program starts");
        assert_eq!(out.status.code(), Some(101), "{:?}", out.status);
        assert_eq!(String::from_utf8_lossy(&out.stderr), STDOUT_WRITE_PANIC);
    }
}

/// GIVEN a program that prints 1
/// AND standard output is closed
/// WHEN it is built and run, with and without `-O2`
/// THEN it exits 0 and writes nothing to stderr
///
/// A closed standard output drops what `print` writes and the program exits 0, as with
/// `println!`.
#[test]
fn print_should_be_dropped_when_stdout_is_closed() {
    let source = "fn main() {\n    print(1)\n}\n";
    for o2 in [false, true] {
        let out = Command::new("sh")
            .args(["-c", r#"exec "$0" >&-"#])
            .arg(compile_tmp("print_closed_fd", source, o2))
            .output()
            .expect("sh starts");
        assert_eq!(out.status.code(), Some(0), "{:?}", out.status);
        assert_eq!(out.stderr, b"");
    }
}

/// GIVEN a program that prints 1, calls `eprint(2)` and prints 3
/// AND standard error is closed
/// WHEN it is built and run, with and without `-O2`
/// THEN it exits 0 and prints 1 and 3 to stdout
///
/// A closed standard error drops what `eprint` writes and the program exits 0.
#[test]
fn eprint_should_be_dropped_when_stderr_is_closed() {
    let source = "fn main() {\n    print(1)\n    eprint(2)\n    print(3)\n}\n";
    for o2 in [false, true] {
        let out = Command::new("sh")
            .args(["-c", r#"exec "$0" 2>&-"#])
            .arg(compile_tmp("eprint_closed_fd", source, o2))
            .output()
            .expect("sh starts");
        assert_eq!(out.status.code(), Some(0), "{:?}", out.status);
        assert_eq!(String::from_utf8_lossy(&out.stdout), "1\n3\n");
    }
}

/// GIVEN a program that prints 1 and then calls `panic("x")`
/// AND standard error is closed
/// WHEN it is built and run, with and without `-O2`
/// THEN it exits 101 and prints 1 to stdout
///
/// A `panic` with a closed standard error still flushes standard output and exits 101.
#[test]
fn panic_should_flush_stdout_and_exit_101_when_stderr_is_closed() {
    let source = "fn main() {\n    print(1)\n    panic(\"x\")\n}\n";
    for o2 in [false, true] {
        let out = Command::new("sh")
            .args(["-c", r#"exec "$0" 2>&-"#])
            .arg(compile_tmp("panic_closed_fd", source, o2))
            .output()
            .expect("sh starts");
        assert_eq!(out.status.code(), Some(101), "{:?}", out.status);
        assert_eq!(String::from_utf8_lossy(&out.stdout), "1\n");
    }
}

/// GIVEN a program that calls `eprint(1)`
/// AND standard error is a pipe with no reader
/// WHEN it is built and run, with and without `-O2`
/// THEN it dies by signal 13
///
/// Standard error with no reader keeps the default SIGPIPE action: the program dies by
/// signal 13, as it does for `print` on standard output.
#[test]
fn eprint_should_die_by_sigpipe_when_stderr_is_a_closed_pipe() {
    let source = "fn main() {\n    eprint(1)\n}\n";
    for o2 in [false, true] {
        let status = Command::new(compile_tmp("eprint_closed_pipe", source, o2))
            .stderr(broken_pipe())
            .status()
            .expect("the program starts");
        assert_eq!(status.signal(), Some(13), "{status:?}");
    }
}

/// GIVEN a program that calls `eprint(1)` and prints 2
/// AND standard error is `/dev/full`
/// WHEN it is built and run, with and without `-O2`
/// THEN it exits 0 and prints 2 to stdout
///
/// A failed write to standard error (`ENOSPC`) is ignored: the program goes on and exits 0.
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "writes to /dev/full, which only Linux has"
)]
fn eprint_should_be_ignored_when_stderr_is_full() {
    let source = "fn main() {\n    eprint(1)\n    print(2)\n}\n";
    for o2 in [false, true] {
        let full = File::options()
            .write(true)
            .open("/dev/full")
            .expect("/dev/full exists on Linux");
        let out = Command::new(compile_tmp("eprint_full", source, o2))
            .stderr(full)
            .output()
            .expect("the program starts");
        assert_eq!(out.status.code(), Some(0), "{:?}", out.status);
        assert_eq!(String::from_utf8_lossy(&out.stdout), "2\n");
    }
}

/// GIVEN a program that prints 1 and then calls `eprint(2)`
/// WHEN it runs with standard output and standard error on one pipe, with and without `-O2`
/// THEN it exits 0 and the pipe holds `2` before `1`
///
/// `eprint` does not flush standard output first: on one pipe the `eprint` line comes before an
/// earlier `print` line, which waits for the exit.
#[test]
fn eprint_should_not_wait_for_earlier_print_lines() {
    let source = "fn main() {\n    print(1)\n    eprint(2)\n}\n";
    for o2 in [false, true] {
        let (status, merged) = run_with_merged_output(&compile_tmp("eprint_order", source, o2));
        assert_eq!(status.code(), Some(0), "{status:?}");
        assert_eq!(merged, "2\n1\n");
    }
}

/// Prints each line of its input.
const ECHO: &str =
    "fn main() {\n    while let line = read_line() {\n        print(line)\n    }\n}\n";

/// Lines of `line <i>` of growing width, each ending in `\n`, up to `total` bytes in all.
fn generated_lines(total: usize) -> Vec<u8> {
    let mut input = Vec::new();
    for i in 0.. {
        let line = format!("line {}\n", "x".repeat(i % 100));
        if input.len() + line.len() > total {
            return input;
        }
        input.extend_from_slice(line.as_bytes());
    }
    unreachable!("the range never ends")
}

/// Prints each of its arguments.
const ECHO_ARGS: &str =
    "fn main(args: [string]) {\n    for a in args {\n        print(a)\n    }\n}\n";

/// GIVEN a line of input and an argument that each hold an invalid UTF-8 byte
/// WHEN programs that echo them are built and run, with and without `-O2`
/// THEN both exit 0 and print the three bytes of `U+FFFD` for the invalid byte
///
/// An invalid byte in a line of input, or in an argument, comes back as the three bytes of
/// `U+FFFD`, which a `.out` file, read through `from_utf8_lossy`, cannot tell from the raw byte.
#[test]
fn invalid_utf8_should_become_the_replacement_character_in_input_and_arguments() {
    for o2 in [false, true] {
        let exe = compile_tmp("echo_repair", ECHO, o2);
        let out = support::Invocation::new(b"a\xFFb\n".to_vec(), Vec::new()).run(&exe, false);
        assert_eq!(out.status.code(), Some(0), "{:?}", out.status);
        assert_eq!(out.stdout, b"a\xEF\xBF\xBDb\n");
        let exe = compile_tmp_for_valgrind("echo_args_repair", ECHO_ARGS, o2);
        let arg = OsStr::from_bytes(b"x\xFFy").to_os_string();
        let out = support::Invocation::new(Vec::new(), vec![arg]).run(&exe, true);
        assert_eq!(out.status.code(), Some(0), "{:?}", out.status);
        assert_eq!(out.stdout, b"x\xEF\xBF\xBDy\n");
    }
}

/// GIVEN a program that prints each of its arguments
/// AND the argument `two words`
/// WHEN it runs with that argument, with and without `-O2`
/// THEN it exits 0 and prints `two words` as one line
///
/// An argument holding a space, which a `// args:` line cannot pass, stays one argument.
#[test]
fn argument_with_a_space_should_stay_one_argument() {
    for o2 in [false, true] {
        let exe = compile_tmp("echo_args_spaces", ECHO_ARGS, o2);
        let out = support::Invocation::new(Vec::new(), vec!["two words".into()]).run(&exe, false);
        assert_eq!(out.status.code(), Some(0), "{:?}", out.status);
        assert_eq!(String::from_utf8_lossy(&out.stdout), "two words\n");
    }
}

/// GIVEN a program that echoes its input
/// AND input of several buffers, with a line longer than one buffer
/// WHEN it runs under Valgrind, with and without `-O2`
/// THEN it exits 0 and prints the input unchanged
///
/// A line longer than the runtime's 8 KiB input buffer, input of several buffers, and a `€`
/// at bytes 8191..8194 (across the first buffer's end when the first read fills it) all come
/// back whole, with no memory error. The `Lines` unit tests force the split itself.
#[test]
fn read_line_should_return_long_lines_whole_across_buffer_refills() {
    let mut first = "a".repeat(8191) + "€";
    first += &"b".repeat(20_000 - first.len());
    let mut input = first.into_bytes();
    input.push(b'\n');
    input.extend(generated_lines(40_000 - input.len()));
    assert_eq!(&input[8191..8194], "€".as_bytes());
    for o2 in [false, true] {
        let exe = compile_tmp_for_valgrind("echo_refill", ECHO, o2);
        let out = support::Invocation::new(input.clone(), Vec::new()).run(&exe, true);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(0), "{stderr}");
        assert!(out.stdout == input, "{stderr}");
    }
}

/// GIVEN a line of 2 MiB that holds a million words
/// WHEN two programs read it, one that keeps `line.words()` in a local and one that counts it, with
/// and without `-O2`
/// THEN both exit 0 and print 1048576
///
/// A line of 2 MiB holds a million words, each found from where the last one ended. A split
/// that rescanned from the start of the line would take far longer than the test's timeout.
/// Both forms run: a `[string]` kept in a local is built word by word, and
/// `line.words().len()` only counts.
#[test]
fn words_should_count_a_million_words_in_a_two_mebibyte_line() {
    let built = "fn main() {\n    if let line = read_line() {\n        let ws = line.words()\n        print(ws.len())\n    }\n}\n";
    let counted = "fn main() {\n    if let line = read_line() {\n        print(line.words().len())\n    }\n}\n";
    let input = "a ".repeat(1 << 20).into_bytes();
    for (name, source) in [("words_linear", built), ("words_count_linear", counted)] {
        for o2 in [false, true] {
            let exe = compile_tmp(name, source, o2);
            let out = support::Invocation::new(input.clone(), Vec::new()).run(&exe, false);
            assert_eq!(out.status.code(), Some(0), "{name}: {:?}", out.status);
            assert_eq!(String::from_utf8_lossy(&out.stdout), "1048576\n", "{name}");
        }
    }
}

/// GIVEN a program that echoes its input
/// AND 1 MiB of input, which is more than a pipe holds
/// WHEN it runs, with and without `-O2`
/// THEN it exits 0 and prints the input unchanged
///
/// More input than a pipe holds reaches the program while the harness reads its output, so
/// neither side waits on the other.
#[test]
fn stdin_larger_than_a_pipe_should_come_back_whole() {
    let input = generated_lines(1 << 20);
    for o2 in [false, true] {
        let exe = compile_tmp("echo_large", ECHO, o2);
        let out = support::Invocation::new(input.clone(), Vec::new()).run(&exe, false);
        assert_eq!(out.status.code(), Some(0), "{:?}", out.status);
        assert!(out.stdout == input, "{} bytes out", out.stdout.len());
    }
}

/// GIVEN a program that reads one line and ends
/// AND 1 MiB of input
/// WHEN it runs, with and without `-O2`
/// THEN it exits 0 and prints the first line
///
/// A program that exits before it reads all its input ends normally; the harness ignores
/// the failed write of the rest.
#[test]
fn program_exiting_before_its_input_ends_should_exit_normally() {
    let source = "fn main() {\n    print(read_line() ?? \"none\")\n}\n";
    let input = generated_lines(1 << 20);
    for o2 in [false, true] {
        let exe = compile_tmp("read_one_line", source, o2);
        let out = support::Invocation::new(input.clone(), Vec::new()).run(&exe, false);
        assert_eq!(out.status.code(), Some(0), "{:?}", out.status);
        assert_eq!(String::from_utf8_lossy(&out.stdout), "line \n");
    }
}

/// GIVEN a program that calls `read_line`
/// AND standard input is a directory
/// WHEN it is built and run, with and without `-O2`
/// THEN it exits 101 and writes only a panic line that has no location
///
/// A failed read (`EISDIR`) is a panic with no location.
#[test]
fn read_line_should_panic_without_a_location_when_stdin_is_a_directory() {
    let source = "fn main() {\n    print(read_line() ?? \"none\")\n}\n";
    for o2 in [false, true] {
        let dir = File::open(env!("CARGO_TARGET_TMPDIR")).expect("opens the directory");
        let out = Command::new(compile_tmp("read_directory", source, o2))
            .stdin(Stdio::from(dir))
            .output()
            .expect("the program starts");
        assert_panics(
            &out,
            "",
            "sisu: panic: standard input could not be read: Is a directory (os error 21)\n",
        );
    }
}

/// GIVEN a program that prints `read_line() ?? "none"`
/// AND standard input is closed
/// WHEN it is built and run, with and without `-O2`
/// THEN it exits 0 and prints `none`
///
/// A closed standard input is the end of input.
#[test]
fn read_line_should_return_none_when_stdin_is_closed() {
    let source = "fn main() {\n    print(read_line() ?? \"none\")\n}\n";
    for o2 in [false, true] {
        let out = Command::new("sh")
            .args(["-c", r#"exec "$0" <&-"#])
            .arg(compile_tmp("read_closed_fd", source, o2))
            .output()
            .expect("sh starts");
        assert_eq!(out.status.code(), Some(0), "{:?}", out.status);
        assert_eq!(String::from_utf8_lossy(&out.stdout), "none\n");
    }
}

/// GIVEN a 1 MiB UTF-8 file in a scratch directory
/// WHEN `read_file` reads it, with and without `-O2`
/// THEN it exits 0 and prints the full length and boundary bytes
#[test]
fn read_file_should_read_one_mebibyte() {
    let dir = empty_dir("read_file_one_mib_dir");
    let mut data = generated_lines(1 << 20);
    data.resize(1 << 20, b'a');
    assert_eq!(data.len(), 1 << 20);
    let path = dir.join("big.txt");
    fs::write(&path, &data).expect("writes the 1 MiB fixture");
    let source = "\
fn main() -> unit | IoError {
    let text = read_file(\"big.txt\")?
    print(text.len())
    print(text.get(0..5) ?? \"none\")
    print(text.get(text.len() - 6..text.len()) ?? \"none\")
}
";
    let expected_end = std::str::from_utf8(&data[data.len() - 6..]).expect("utf8 tail");
    for o2 in [false, true] {
        let exe = compile_tmp("read_file_one_mib", source, o2);
        let out = Command::new(&exe)
            .current_dir(&dir)
            .output()
            .expect("the program starts");
        assert_eq!(out.status.code(), Some(0), "{:?}", out.status);
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            format!("{}\nline \n{expected_end}\n", data.len())
        );
        assert_eq!(String::from_utf8_lossy(&out.stderr), "");
    }
}

/// GIVEN a file without read permission, when not running as root
/// WHEN `read_file` reads it, with and without `-O2`
/// THEN it reports `PermissionDenied` with its path
#[test]
fn read_file_should_report_permission_denied() {
    use std::os::unix::fs::PermissionsExt;

    let id_out = Command::new("id").arg("-u").output().expect("runs id -u");
    if String::from_utf8_lossy(&id_out.stdout).trim() == "0" {
        return;
    }
    let dir = empty_dir("read_file_permission_denied_dir");
    let path = dir.join("secret.txt");
    fs::write(&path, "hidden").expect("writes the fixture file");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).expect("removes read permission");
    let source = "\
fn main() {
    match read_file(\"secret.txt\") {
        Ok(_) => print(\"unexpected\")
        Err(err) => print(err.to_string())
    }
}
";
    let result = panic::catch_unwind(AssertUnwindSafe(|| {
        for o2 in [false, true] {
            let exe = compile_tmp("read_file_permission_denied", source, o2);
            let out = Command::new(&exe)
                .current_dir(&dir)
                .output()
                .expect("the program starts");
            assert_eq!(out.status.code(), Some(0), "{:?}", out.status);
            assert_eq!(
                String::from_utf8_lossy(&out.stdout),
                "cannot open \"secret.txt\": permission denied\n"
            );
            assert_eq!(String::from_utf8_lossy(&out.stderr), "");
        }
    }));
    drop(fs::set_permissions(
        &path,
        fs::Permissions::from_mode(0o600),
    ));
    if let Err(payload) = result {
        panic::resume_unwind(payload);
    }
}

/// GIVEN a program that prints 3000 lines and then dies by a stack overflow
/// AND standard output is a pipe
/// WHEN it runs
/// THEN it dies by signal 11 and the pipe holds whole lines, in order, of at least 8192 bytes but
/// not all
///
/// Output goes out in blocks while the program runs: a program that prints 3000 lines and
/// then dies by a stack overflow leaves whole blocks on a pipe and loses only the tail.
#[test]
fn full_blocks_of_output_should_survive_a_stack_overflow() {
    let source = "fn dive(n: i64) -> i64 {\n    dive(n + 1) + 1\n}\nfn main() {\n    let mut i = 0\n    while i < 3000 {\n        print(i)\n        i += 1\n    }\n    print(dive(0))\n}\n";
    let exe = compile_tmp("blocks_then_crash", source, false);
    let out = Command::new("sh")
        .args(["-c", r#"ulimit -c 0 && exec "$0""#])
        .arg(exe)
        .output()
        .expect("sh starts");
    assert_eq!(out.status.signal(), Some(11), "{:?}", out.status);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let all: String = (0..3000).map(|i| i.to_string() + "\n").collect();
    assert!(stdout.len() >= 8192, "{} bytes", stdout.len());
    assert!(stdout.len() < all.len(), "the tail is still in the buffer");
    assert!(all.starts_with(&*stdout), "whole lines, in order");
    assert!(stdout.ends_with('\n'), "{stdout:?}");
}

/// GIVEN two programs that print 1 line and 20 000 lines
/// WHEN each runs under Valgrind
/// THEN both make the same number of allocations
///
/// `print` collects its output in one buffer, however much the program prints.
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "reads Valgrind's output, and Valgrind runs only on Linux"
)]
fn print_should_allocate_one_buffer_however_much_it_prints() {
    let program = |limit: u32| {
        format!(
            "fn main() {{\n    let mut i = 0\n    while i < {limit} {{\n        print(i)\n        i += 1\n    }}\n}}\n"
        )
    };
    let (_, one) = heap_allocs(
        &compile_tmp_for_valgrind("one_buffer_k1", &program(1), false),
        b"",
    );
    let (_, many) = heap_allocs(
        &compile_tmp_for_valgrind("one_buffer_k20000", &program(20_000), false),
        b"",
    );
    assert_eq!(many, one);
}

/// GIVEN a program that prints 100 000 numbers
/// AND standard output is a file
/// WHEN it is built and run, with and without `-O2`
/// THEN it exits 0 and the file holds every number, in order
///
/// Enough output to fill the buffer many times arrives whole and in order.
#[test]
fn long_output_to_a_file_should_arrive_whole_and_in_order() {
    let source = "fn main() {\n    let mut i = 0\n    while i < 100_000 {\n        print(i)\n        i += 1\n    }\n}\n";
    let numbers: Vec<String> = (0..100_000).map(|i| i.to_string()).collect();
    let expected = numbers.join("\n") + "\n";
    for o2 in [false, true] {
        let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join("long_output.txt");
        let status = Command::new(compile_tmp("long_output", source, o2))
            .stdout(File::create(&path).expect("creates the file"))
            .status()
            .expect("the program starts");
        assert_eq!(status.code(), Some(0), "{status:?}");
        assert_eq!(fs::read_to_string(&path).expect("reads the file"), expected);
    }
}

/// A `panic_cases` row that reads `xs[i]` from a 5-element `xs`, with `i` bound to `index`;
/// the panic is at `i`, on line 4, column 14.
fn bounds_case(index: &str, message: &str) -> (String, String) {
    (
        format!(
            "fn main() {{\n    let xs = [1, 2, 3, 4, 5]\n    let i = {index}\n    print(xs[i])\n}}\n"
        ),
        format!("4:14: {message}"),
    )
}

/// GIVEN a build that links mimalloc, a stripped build and a system build
/// WHEN each runs under Valgrind
/// THEN the first two panic with a message that names the cause
/// AND the system build exits 0 and prints the symbol name
///
/// The Valgrind runs refuse a build that links mimalloc, whose blocks Valgrind cannot see, and a
/// stripped build, whose allocator they cannot tell. The guard reads symbols, not bytes: the
/// program prints the name of the symbol it looks for, and its system build is accepted.
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "the guard runs with Valgrind, and Valgrind runs only on Linux"
)]
fn valgrind_runs_should_refuse_a_mimalloc_build_and_a_stripped_build() {
    const PROGRAM: &str = "fn main() {\n    print(\"mi_malloc_aligned\")\n}\n";
    // Every build before any `panic_message`, so a failed compile is not taken for the guard.
    let default = compile_tmp("refuse_default", PROGRAM, false);
    let system = compile_tmp_for_valgrind("refuse_system", PROGRAM, false);
    let stripped = Path::new(env!("CARGO_TARGET_TMPDIR")).join("refuse_stripped");
    fs::copy(&system, &stripped).expect("copies the system build");
    let status = Command::new("strip")
        .arg(&stripped)
        .status()
        .expect("strip starts");
    assert!(status.success(), "strip: {status:?}");
    let message = panic_message(|| {
        support::Invocation::default().run(&default, true);
    });
    assert!(message.contains("--allocator system"), "{message}");
    let message = panic_message(|| {
        support::Invocation::default().run(&stripped, true);
    });
    assert!(message.contains("`main`"), "{message}");
    let out = support::Invocation::default().run(&system, true);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), "mi_malloc_aligned\n");
}

/// GIVEN a build with no `--allocator` flag and a system build
/// WHEN `require_mimalloc` checks each
/// THEN it accepts the first and panics on the second with a message that names the cause
///
/// The `tests/run` harness uses it on its `-O2` build on mimalloc.
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "macOS symbol names have a leading `_`, so the check runs on Linux only"
)]
fn require_mimalloc_should_accept_a_default_build_and_refuse_a_system_build() {
    const PROGRAM: &str = "fn main() {\n    print(1)\n}\n";
    let default = compile_tmp("require_default", PROGRAM, true);
    let system = compile_tmp_for_valgrind("require_system", PROGRAM, true);
    support::require_mimalloc(&default);
    let message = panic_message(|| support::require_mimalloc(&system));
    assert!(message.contains("does not link mimalloc"), "{message}");
}

/// A program that allocates an array and an object, prints 3 and frees both.
const ALLOCATES_AND_PRINTS_3: &str = "struct Box {\n    n: i64\n}\n\nfn main() {\n    let xs = [1, 2, 3]\n    let b = Box(n: xs[2])\n    print(b.n)\n}\n";

/// A program that holds an array and indexes it out of bounds.
const INDEXES_OUT_OF_BOUNDS: &str =
    "fn main() {\n    let xs = [1, 2, 3]\n    let i = 7\n    print(xs[i])\n}\n";

/// `sisu build --sanitize address <flags>` of `source`, written as `<name>.sisu` in the scratch
/// directory, with the LLVM `bin` first on `PATH` for `--linker lld`. Returns the executable,
/// which the flags name, so that two builds of one program do not share a file.
fn sanitized_exe(name: &str, source: &str, flags: &[&str]) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    fs::write(dir.join(format!("{name}.sisu")), source).expect("writes");
    let words: Vec<&str> = flags.iter().map(|f| f.trim_start_matches('-')).collect();
    let exe = dir.join(format!("{name}-asan-{}", words.join("-")));
    let flags: Vec<&str> = ["--sanitize", "address"]
        .into_iter()
        .chain(flags.iter().copied())
        .collect();
    let out = support::sisu(dir, &format!("{name}.sisu"), &exe, &flags)
        .env("PATH", path_with_llvm_first())
        .output()
        .expect("sisu starts");
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    exe
}

/// A command that runs a sanitized executable. `ASAN_OPTIONS` is set and `LSAN_OPTIONS` is
/// removed, so that the environment of the developer cannot turn off a report that a test
/// expects: [`support::ASAN_OPTIONS`] are the options that the harness uses. `sisu` itself does
/// not read or set these variables.
fn sanitized_command(program: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(program);
    command
        .env("ASAN_OPTIONS", support::ASAN_OPTIONS)
        .env_remove("LSAN_OPTIONS");
    command
}

/// `PATH` with the `bin` of the LLVM that `sisu` builds with first, where `ld.lld` is.
fn path_with_llvm_first() -> OsString {
    let bin = Path::new(env!("LLVM_SYS_231_PREFIX")).join("bin");
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&path)))
        .expect("PATH joins")
}

/// GIVEN a program that allocates, prints 3 and frees everything
/// WHEN `sisu <command> --sanitize address <flags>` builds and runs it
/// THEN it exits 0
/// AND stdout is "3\n"
/// AND stderr is empty
/// AND each `build` executable holds `asan.module_ctor`, which only the `asan` pass makes
/// AND the plain build of the program holds none
///
/// The flags are none, `-O2`, `--rc-checks`, `-O3` and `--linker lld` for `build`, and none for
/// `run`.
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "ASan works only on Linux")]
fn sanitized_build_should_behave_as_the_plain_build() {
    const CTOR: &str = "asan.module_ctor";
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let plain = compile_tmp("sanitized_behaves_plain", ALLOCATES_AND_PRINTS_3, false);
    assert!(
        !support::defined_symbols(&plain)
            .iter()
            .any(|name| name == CTOR),
        "the plain build should hold no {CTOR}"
    );
    for flags in [
        &[][..],
        &["-O2"],
        &["--rc-checks"],
        &["-O3"],
        &["--linker", "lld"],
    ] {
        let exe = sanitized_exe("sanitized_behaves", ALLOCATES_AND_PRINTS_3, flags);
        let out = sanitized_command(&exe)
            .output()
            .expect("the program starts");
        assert_eq!(out.status.code(), Some(0), "{flags:?}: {out:?}");
        assert_eq!(String::from_utf8_lossy(&out.stdout), "3\n", "{flags:?}");
        assert_eq!(String::from_utf8_lossy(&out.stderr), "", "{flags:?}");
        assert!(
            support::defined_symbols(&exe)
                .iter()
                .any(|name| name == CTOR),
            "{flags:?}: the sanitized build should hold {CTOR}"
        );
    }
    fs::write(
        dir.join("sanitized_behaves_run.sisu"),
        ALLOCATES_AND_PRINTS_3,
    )
    .expect("writes");
    let out = sanitized_command(env!("CARGO_BIN_EXE_sisu"))
        .current_dir(dir)
        .args([
            "run",
            "--no-cache",
            "--sanitize",
            "address",
            "sanitized_behaves_run.sisu",
        ])
        .output()
        .expect("sisu starts");
    assert_eq!(out.status.code(), Some(0), "run: {out:?}");
    assert_eq!(String::from_utf8_lossy(&out.stdout), "3\n", "run");
    assert_eq!(String::from_utf8_lossy(&out.stderr), "", "run");
}

/// GIVEN a program
/// WHEN `sisu build --sanitize address` builds it
/// THEN the symbols of the executable hold `sisu_flush_stdout`
/// AND they hold no mimalloc symbol
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "ASan works only on Linux")]
fn sanitized_build_should_link_the_system_allocator() {
    let exe = sanitized_exe("sanitized_system", PRINTS_1, &[]);
    let symbols = support::defined_symbols(&exe);
    assert!(symbols.iter().any(|name| name == "sisu_flush_stdout"));
    support::refuse_mimalloc(&exe);
}

/// GIVEN a program that prints 3
/// WHEN `sisu run --sanitize address --allocator system` runs it
/// THEN it exits 0
/// AND stdout is "3\n"
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "ASan works only on Linux")]
fn sanitized_run_should_accept_the_system_allocator() {
    let out = sanitized_command(env!("CARGO_BIN_EXE_sisu"))
        .current_dir(env!("CARGO_TARGET_TMPDIR"))
        .args([
            "run",
            "--no-cache",
            "--sanitize",
            "address",
            "--allocator",
            "system",
            "-e",
            "fn main() {\n    print(3)\n}\n",
        ])
        .output()
        .expect("sisu starts");
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(String::from_utf8_lossy(&out.stdout), "3\n");
}

/// GIVEN a program that holds an array and then indexes it out of bounds
/// WHEN it runs, built with `--sanitize address` at `-O0`
/// THEN it exits 101
/// AND stderr is the panic line of the plain build
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "ASan works only on Linux")]
fn sanitized_panic_should_keep_its_exit_code_and_print_no_report() {
    let plain = compile_tmp("sanitized_panic", INDEXES_OUT_OF_BOUNDS, false);
    let plain = Command::new(plain).output().expect("the program starts");
    assert_eq!(plain.status.code(), Some(101), "{plain:?}");
    let exe = sanitized_exe("sanitized_panic", INDEXES_OUT_OF_BOUNDS, &[]);
    let out = sanitized_command(&exe)
        .output()
        .expect("the program starts");
    assert_eq!(out.status.code(), Some(101), "{out:?}");
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&plain.stderr)
    );
}

/// GIVEN an owned `match` whose guard reads a borrowed binding and panics
/// WHEN it is built with `--sanitize address` and `--rc-checks` and runs
/// THEN it exits 101 with no `ASan` or RC check error
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "ASan works only on Linux")]
fn panicking_guard_should_not_use_after_free_under_asan_and_rc_checks() {
    let source = "\
enum Msg {
    Text(string)
    Empty
}

fn check_msg(move m: Msg) -> i64 {
    match m {
        Text(s) if ({ if s.len() > 0 { panic(\"guard boom: {s}\") }; true }) => s.len()
        _ => 0
    }
}

fn main() {
    let prefix = read_line() ?? \"hello\"
    print(check_msg(Msg.Text(\"{prefix}!\")))
}
";
    let exe = sanitized_exe("panicking_guard", source, &["--rc-checks"]);
    let out = sanitized_command(&exe)
        .stdin(Stdio::null())
        .output()
        .expect("the program starts");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(101), "stderr:\n{stderr}");
    assert!(
        stderr.contains("guard boom: hello!"),
        "expected panic message with borrowed value in stderr:\n{stderr}"
    );
    assert!(
        !stderr.contains("AddressSanitizer"),
        "unexpected ASan report:\n{stderr}"
    );
    assert!(
        !stderr.contains("sisu: rc check:"),
        "unexpected RC check error:\n{stderr}"
    );
}

/// GIVEN a program that prints its arguments
/// WHEN `sisu run --sanitize address -e <program> -- a b` runs it
/// THEN it exits 0
/// AND stdout is what `sisu run` prints without the flag, and names `a` and `b`
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "ASan works only on Linux")]
fn sanitized_run_should_pass_on_the_arguments_of_an_inline_program() {
    let run = |flags: &[&str]| {
        sanitized_command(env!("CARGO_BIN_EXE_sisu"))
            .current_dir(env!("CARGO_TARGET_TMPDIR"))
            .arg("run")
            .arg("--no-cache")
            .args(flags)
            .args(["-e", ECHO_ARGS, "--", "a", "b"])
            .output()
            .expect("sisu starts")
    };
    let plain = run(&[]);
    assert_eq!(plain.status.code(), Some(0), "{plain:?}");
    let out = run(&["--sanitize", "address"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(stdout, String::from_utf8_lossy(&plain.stdout));
    assert!(stdout.lines().any(|line| line == "a"), "{stdout}");
    assert!(stdout.lines().any(|line| line == "b"), "{stdout}");
}

/// The section table of `path`, from `readelf -S --wide`. The command must exit 0.
fn readelf_sections(path: &Path) -> String {
    let out = Command::new("readelf")
        .args(["-S", "--wide"])
        .arg(path)
        .output()
        .expect("readelf starts");
    assert!(
        out.status.success(),
        "`readelf -S --wide {}` failed: {:?}\n{}",
        path.display(),
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Whether `sections` lists a section called `name`, as a whole word: `.debug_line` is not
/// `.debug_line_str`.
fn has_section(sections: &str, name: &str) -> bool {
    sections
        .split(|c: char| c.is_whitespace() || c == ']')
        .any(|word| word == name)
}

/// GIVEN the `hello` case of `tests/run`, and a runtime archive that holds `.debug_info`
/// WHEN it is built
/// THEN the executable has no `.debug_info` and no `.debug_line` section
/// AND its symbol table still defines `main` and `sisu_flush_stdout`
/// AND uncalled runtime functions such as `sisu_alloc` are dropped
///
/// Sisu emits no debug info, so the sections are the DWARF of Rust's standard library from the
/// runtime archive. The linker spends most of its time on them. The test does not look for every
/// name that starts with `.debug_`: `.debug_gdb_scripts` is not debug info and stays. The Valgrind
/// guard reads the symbol table, so the symbols must stay.
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "reads ELF sections; the flag is Linux only"
)]
fn build_should_not_copy_the_runtime_debug_info() {
    let archive =
        Path::new(env!("CARGO_BIN_EXE_sisu")).with_file_name("libsisu_runtime_mimalloc.a");
    assert!(
        has_section(&readelf_sections(&archive), ".debug_info"),
        "{} holds no `.debug_info`, so this test cannot show that the build drops it",
        archive.display()
    );
    let source = fs::read_to_string(Path::new(RUN).join("hello.sisu")).expect("reads the case");
    let exe = compile_tmp("runtime_debug_info", &source, false);
    let sections = readelf_sections(&exe);
    for name in [".debug_info", ".debug_line"] {
        assert!(
            !has_section(&sections, name),
            "{} holds a {name} section",
            exe.display()
        );
    }
    // `defined_symbols` asserts that `nm` lists `main`.
    let symbols = support::defined_symbols(&exe);
    assert!(
        symbols.iter().any(|name| name == "sisu_flush_stdout"),
        "expected `sisu_flush_stdout` in symbols of {}",
        exe.display()
    );
    assert!(
        !symbols.iter().any(|name| name == "sisu_alloc"),
        "uncalled `sisu_alloc` should be dropped by `--gc-sections` from {}",
        exe.display()
    );
}

/// GIVEN a passing run case
/// WHEN the output test runs it
/// THEN its build directory holds O0 and O2-mimalloc and no `ASan` or System build
/// AND both executables link mimalloc
///
/// Without the `-O2` build on mimalloc, no test runs `-O2` code on the allocator that users get.
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "macOS symbol names have a leading `_`, so the check runs on Linux only"
)]
fn run_case_should_build_only_the_plain_and_o2_mimalloc_executables() {
    let dir = fixture("run_case_builds_only_plain_and_o2_mimalloc", &PASSING_CASE);
    let source = dir.join("a.sisu");
    support::run(&source, false);
    let builds = support::case_path(&source);
    assert_eq!(file_names(&builds), ["O0", "O2-mimalloc"]);
    for name in ["O0", "O2-mimalloc"] {
        support::require_mimalloc(&builds.join(name));
    }
}

/// The names of the entries of `dir`, sorted.
fn file_names(dir: &Path) -> Vec<String> {
    support::sorted_entries(dir)
        .iter()
        .map(|path| {
            path.file_name()
                .expect("an entry should have a name")
                .to_string_lossy()
                .into_owned()
        })
        .collect()
}

/// Writes `source` to `<CARGO_TARGET_TMPDIR>/<name>.sisu`, builds it with `--rc-checks`, at
/// `-O2` if `o2`, into `<name>-rc` or `<name>-rc-O2`, and runs it.
fn run_rc_checked(name: &str, source: &str, o2: bool) -> Output {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    fs::write(dir.join(format!("{name}.sisu")), source).expect("writes");
    let (exe, flags): (_, &[&str]) = if o2 {
        (format!("{name}-rc-O2"), &["-O2", "--rc-checks"])
    } else {
        (format!("{name}-rc"), &["--rc-checks"])
    };
    let exe = dir.join(exe);
    support::compile(dir, name, &exe, flags);
    Command::new(exe).output().expect("the program starts")
}

/// GIVEN a program that holds a live array allocation and then divides by zero
/// AND it is built with `--rc-checks`
/// WHEN it runs
/// THEN it exits 101 with the panic line and no live-object report
///
/// A panic exits 101 without releasing, so the array `xs` still holds is no leak to report.
#[test]
fn rc_checks_should_not_report_a_leak_when_the_program_panics() {
    let out = run_rc_checked(
        "rc_panic",
        "fn main() {\n    let xs = [1, 2, 3]\n    let z = 0\n    print(1 / z)\n    print(xs[0])\n}\n",
        false,
    );
    assert_panics(
        &out,
        "",
        "sisu: panic at rc_panic.sisu:4:11: division by zero\n",
    );
}

/// GIVEN a program that divides by zero
/// AND standard error is `/dev/full`
/// WHEN it is built and run
/// THEN it exits 101
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "writes to /dev/full, which only Linux has"
)]
fn panic_should_exit_101_when_stderr_is_full() {
    // Writes to /dev/full fail with ENOSPC, so the runtime's panic line cannot be written.
    let full = File::options()
        .write(true)
        .open("/dev/full")
        .expect("/dev/full exists on Linux");
    let exe = compile_tmp(
        "stderr_full",
        "fn main() {\n    let z = 0\n    print(1 / z)\n}\n",
        false,
    );
    let status = Command::new(exe)
        .stderr(Stdio::from(full))
        .status()
        .expect("the program starts");
    assert_eq!(status.code(), Some(101));
}

/// GIVEN a source file `overwrite_input.sisu`
/// WHEN `sisu build` gets that file, or `./overwrite_input.sisu`, as the output path
/// THEN it exits 1 and says the output would overwrite the input
/// AND the source file is unchanged
#[test]
fn build_should_refuse_an_output_that_names_the_input() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let source = "fn main() {\n    print(1)\n}\n";
    let input = dir.join("overwrite_input.sisu");
    fs::write(&input, source).expect("writes");
    for output in ["overwrite_input.sisu", "./overwrite_input.sisu"] {
        let out = support::sisu(dir, "overwrite_input.sisu", Path::new(output), &[])
            .output()
            .expect("sisu starts");
        assert_eq!(out.status.code(), Some(1), "output {output}");
        assert_eq!(
            String::from_utf8_lossy(&out.stderr),
            format!("sisu: output {output} would overwrite the input\n")
        );
        assert_eq!(fs::read_to_string(&input).expect("reads"), source);
    }
}

/// GIVEN a file `my prog` that has no extension, and a file `my prog.sisu`
/// WHEN `sisu build` runs on each without `-o`
/// THEN the first build exits 1 and leaves the file as it was
/// AND the second build makes the executable `my prog`, which prints 1
///
/// Without `-o`, a file with no extension would be built over itself, and a stem with a space
/// names the executable whole.
#[test]
fn build_should_name_the_executable_after_the_whole_file_stem() {
    let dir = empty_dir("build_whole_stem");
    let source = "fn main() {\n    print(1)\n}\n";
    let build = |input: &str| {
        Command::new(env!("CARGO_BIN_EXE_sisu"))
            .current_dir(&dir)
            .args(["build", input])
            .output()
            .expect("sisu starts")
    };
    fs::write(dir.join("my prog"), source).expect("writes");
    let out = build("my prog");
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "sisu: output my prog would overwrite the input\n"
    );
    assert_eq!(
        fs::read_to_string(dir.join("my prog")).expect("reads"),
        source
    );
    fs::remove_file(dir.join("my prog")).expect("removes");
    fs::write(dir.join("my prog.sisu"), source).expect("writes");
    let out = build("my prog.sisu");
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let run = Command::new(dir.join("my prog"))
        .output()
        .expect("the program starts");
    assert_eq!(String::from_utf8_lossy(&run.stdout), "1\n");
}

/// Builds the `tests/run` case `loops` with `flags` and `PATH`, runs it, and checks its output.
/// Returns the executable's bytes.
fn build_loops(exe: &str, flags: &[&str], path: &OsStr) -> Vec<u8> {
    let exe = Path::new(env!("CARGO_TARGET_TMPDIR")).join(exe);
    let out = support::sisu(Path::new(RUN), "loops.sisu", &exe, flags)
        .env("PATH", path)
        .output()
        .expect("sisu starts");
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let run = Command::new(&exe).output().expect("the program starts");
    assert_eq!(
        run.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&run.stdout),
        fs::read_to_string(Path::new(RUN).join("loops.out")).expect("reads the expected output"),
        "stdout should match loops.out"
    );
    fs::read(&exe).expect("reads the executable")
}

/// GIVEN the `loops` case of `tests/run`
/// WHEN it is built with `-O3` and run
/// THEN it exits 0 and prints the contents of `loops.out`
#[test]
fn o3_build_should_make_a_program_that_runs() {
    build_loops(
        "loops-O3",
        &["-O3"],
        &std::env::var_os("PATH").unwrap_or_default(),
    );
}

/// GIVEN the `loops` case of `tests/run` and `ld.lld` on `PATH`
/// WHEN it is built with `--linker lld` and with `--linker bfd`
/// THEN only the first executable records `Linker: LLD`
///
/// `--linker lld` links with LLVM's `ld.lld`, which records itself in the `.comment` section;
/// GNU ld, which `--linker bfd` picks, does not. `cc`'s default linker varies by host, so the
/// test names both.
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "reads the ELF `.comment` section and GNU ld"
)]
fn linker_flag_should_pick_the_named_linker() {
    let bin = Path::new(env!("LLVM_SYS_231_PREFIX")).join("bin");
    let path = std::env::var_os("PATH").unwrap_or_default();
    let path = std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&path)))
        .expect("PATH joins");
    let lld = build_loops("loops-lld", &["--linker", "lld"], &path);
    assert!(lld.windows(11).any(|w| w == b"Linker: LLD"));
    let bfd = build_loops("loops-bfd", &["--linker", "bfd"], &path);
    assert!(!bfd.windows(11).any(|w| w == b"Linker: LLD"));
}

/// GIVEN the `loops` case of `tests/run`
/// AND `PATH` holds only `cc` and `COMPILER_PATH` holds `ld.lld`
/// WHEN it is built with `--linker lld`
/// THEN it exits 0 and the executable records `Linker: LLD`
///
/// gcc finds a linker in `COMPILER_PATH` too, so `--linker` does not require it on `PATH`.
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "links with `--linker lld`, and Apple's clang looks for `ld64.lld`, which `.llvm/23` lacks"
)]
fn linker_flag_should_work_when_the_linker_is_only_in_compiler_path() {
    let exe = Path::new(env!("CARGO_TARGET_TMPDIR")).join("loops-compiler-path");
    let out = support::sisu(Path::new(RUN), "loops.sisu", &exe, &["--linker", "lld"])
        .env("PATH", only_cc("only_cc_compiler_path"))
        .env(
            "COMPILER_PATH",
            Path::new(env!("LLVM_SYS_231_PREFIX")).join("bin"),
        )
        .output()
        .expect("sisu starts");
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let executable = fs::read(&exe).expect("reads the executable");
    assert!(executable.windows(11).any(|w| w == b"Linker: LLD"));
}

/// GIVEN the `loops` case of `tests/run`
/// AND `PATH` holds only `cc`
/// WHEN it is built with `--linker mold`
/// THEN it exits 1 and the first stderr line names the linker
/// AND the output directory stays empty
///
/// With only `cc` on `PATH`, `cc` runs and fails to find `ld.mold` (`ld64.mold` on macOS);
/// `sisu` names it.
#[test]
fn build_should_name_a_linker_that_is_missing_from_path() {
    let empty = empty_dir("no_linker_on_path");
    let exe = empty.join("loops");
    let out = support::sisu(Path::new(RUN), "loops.sisu", &exe, &["--linker", "mold"])
        .env("PATH", only_cc("only_cc_on_path"))
        .env_remove("COMPILER_PATH")
        .output()
        .expect("sisu starts");
    assert_eq!(out.status.code(), Some(1));
    // cc's own message follows on the next lines.
    let linker = if cfg!(target_os = "macos") {
        "ld64.mold"
    } else {
        "ld.mold"
    };
    assert_eq!(
        String::from_utf8_lossy(&out.stderr).lines().next(),
        Some(
            format!("sisu: linker {linker} not found on PATH; cc failed: exit status: 1").as_str()
        )
    );
    assert_empty(&empty);
}

/// GIVEN the `loops` case of `tests/run`
/// AND `PATH` holds only `cc`
/// WHEN it is built with `--linker mold --timings`
/// THEN it exits 1 and the first stderr line names the linker
/// AND no stage of the front end ran
/// AND the message holds no verbose line of gcc's `collect2`
///
/// The test looks for `timings: lex`, not `timings: codegen`: the line `timings: codegen units`
/// also starts with `timings: codegen`.
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "the linker probe runs on Linux only"
)]
fn build_should_find_a_missing_linker_before_the_front_end() {
    let empty = empty_dir("no_linker_before_front_end");
    let exe = empty.join("loops");
    let out = support::sisu(
        Path::new(RUN),
        "loops.sisu",
        &exe,
        &["--linker", "mold", "--timings"],
    )
    .env("PATH", only_cc("only_cc_before_front_end"))
    .env_remove("COMPILER_PATH")
    .output()
    .expect("sisu starts");
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        stderr.lines().next(),
        Some("sisu: linker ld.mold not found on PATH; cc failed: exit status: 1")
    );
    assert!(
        !stderr.lines().any(|line| line.starts_with("timings: lex")),
        "the front end ran: {stderr}"
    );
    // gcc's `collect2` reads `--version` as a request for verbose output.
    assert!(
        !stderr
            .lines()
            .any(|line| line.starts_with("collect2 version") || line.starts_with("[cannot find")),
        "the message holds collect2's verbose lines: {stderr}"
    );
    assert_empty(&empty);
}

/// GIVEN the `loops` case of `tests/run`
/// AND a `PATH` with no `cc`
/// WHEN it is built with `--linker mold --timings`
/// THEN it exits 1, stderr says that `cc` cannot run, and no stage of the front end ran
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "the linker probe runs on Linux only"
)]
fn linker_check_should_report_a_cc_that_cannot_run_before_the_front_end() {
    let empty = empty_dir("no_cc_before_front_end");
    let out = support::sisu(
        Path::new(RUN),
        "loops.sisu",
        &empty.join("loops"),
        &["--linker", "mold", "--timings"],
    )
    .env("PATH", empty_dir("no_cc_before_front_end_path"))
    .env_remove("COMPILER_PATH")
    .output()
    .expect("sisu starts");
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        stderr.lines().next(),
        Some("sisu: cannot run cc: No such file or directory (os error 2)")
    );
    assert!(
        !stderr.lines().any(|line| line.starts_with("timings: lex")),
        "the front end ran: {stderr}"
    );
    assert_empty(&empty);
}

/// GIVEN the `loops` case of `tests/run`
/// AND a `PATH` with no `cc`
/// WHEN `sisu build --timings` runs without `--linker`
/// THEN it exits 1 and stderr says that `cc` cannot run
/// AND no front-end stage runs and the output directory stays empty
#[test]
fn build_without_linker_should_report_missing_cc_before_the_front_end() {
    let empty = empty_dir("no_linker_no_cc_before_front_end");
    let out = support::sisu(
        Path::new(RUN),
        "loops.sisu",
        &empty.join("loops"),
        &["--timings"],
    )
    .env("PATH", empty_dir("no_linker_no_cc_before_front_end_path"))
    .env_remove("COMPILER_PATH")
    .output()
    .expect("sisu starts");
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        stderr.lines().next(),
        Some("sisu: cannot run cc: No such file or directory (os error 2)")
    );
    assert!(
        !stderr.lines().any(|line| line.starts_with("timings: lex")),
        "the front end ran: {stderr}"
    );
    assert_empty(&empty);
}

/// GIVEN the `loops` case of `tests/run`
/// AND a `PATH` with a non-executable `cc` file
/// WHEN `sisu build --timings` runs without `--linker`
/// THEN it exits 1 and stderr reports permission denied for `cc`
/// AND no front-end stage runs and the output directory stays empty
#[test]
fn build_without_linker_should_report_non_executable_cc_before_the_front_end() {
    use std::os::unix::fs::PermissionsExt as _;

    let empty = empty_dir("no_linker_non_exec_cc_before_front_end");
    let bin = empty_dir("no_linker_non_exec_cc_before_front_end_path");
    let cc = bin.join("cc");
    fs::write(&cc, "#!/bin/sh\nexit 0\n").expect("writes cc");
    fs::set_permissions(&cc, fs::Permissions::from_mode(0o644)).expect("sets mode 0644 on cc");
    let out = support::sisu(
        Path::new(RUN),
        "loops.sisu",
        &empty.join("loops"),
        &["--timings"],
    )
    .env("PATH", &bin)
    .env_remove("COMPILER_PATH")
    .output()
    .expect("sisu starts");
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        stderr.lines().next(),
        Some("sisu: cannot run cc: Permission denied (os error 13)")
    );
    assert!(
        !stderr.lines().any(|line| line.starts_with("timings: lex")),
        "the front end ran: {stderr}"
    );
    assert_empty(&empty);
}

/// GIVEN the `loops` case of `tests/run`
/// AND an empty `PATH` in an empty working directory
/// WHEN `sisu build --timings` runs without `--linker`
/// THEN it exits 1 and stderr says that `cc` cannot run
/// AND no front-end stage runs and the output directory stays empty
#[test]
fn build_without_linker_should_report_missing_cc_when_path_is_empty() {
    let empty = empty_dir("no_linker_empty_path_before_front_end");
    let out = support::sisu(
        &empty,
        &format!("{RUN}/loops.sisu"),
        &empty.join("loops"),
        &["--timings"],
    )
    .env("PATH", "")
    .env_remove("COMPILER_PATH")
    .output()
    .expect("sisu starts");
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        stderr.lines().next(),
        Some("sisu: cannot run cc: No such file or directory (os error 2)")
    );
    assert!(
        !stderr.lines().any(|line| line.starts_with("timings: lex")),
        "the front end ran: {stderr}"
    );
    assert_empty(&empty);
}

/// GIVEN the `loops` case of `tests/run`
/// AND an unset `PATH`
/// WHEN `sisu build --timings` runs without `--linker`
/// THEN stderr contains a `timings: lex` line because the early `cc` probe skips an unset `PATH`
#[test]
fn build_without_linker_should_skip_cc_probe_when_path_is_unset() {
    let out_dir = empty_dir("no_linker_unset_path_cc_probe");
    let out = support::sisu(
        Path::new(RUN),
        "loops.sisu",
        &out_dir.join("loops"),
        &["--timings"],
    )
    .env_remove("PATH")
    .env_remove("COMPILER_PATH")
    .output()
    .expect("sisu starts");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.lines().any(|line| line.starts_with("timings: lex")),
        "the front end should run when PATH is unset: {stderr}"
    );
}

/// GIVEN the `loops` case of `tests/run`
/// AND a `PATH` whose `cc` writes two lines to stderr and exits 1, as a `cc` that is not gcc does
/// WHEN it is built with `--linker mold --timings`
/// THEN it exits 1, stderr names the linker and then holds both lines of `cc`
/// AND no stage of the front end ran
///
/// Only the first two lines of gcc's `collect2` are dropped; the message of another `cc` is kept.
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "the linker probe runs on Linux only"
)]
fn linker_check_should_keep_each_line_of_a_cc_that_is_not_gcc() {
    let empty = empty_dir("other_cc_before_front_end");
    let out = support::sisu(
        Path::new(RUN),
        "loops.sisu",
        &empty.join("loops"),
        &["--linker", "mold", "--timings"],
    )
    .env(
        "PATH",
        failing_cc(
            "other_cc_before_front_end_path",
            "fake cc: first line\nfake cc: second line",
        ),
    )
    .env_remove("COMPILER_PATH")
    .output()
    .expect("sisu starts");
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    let lines: Vec<&str> = stderr.lines().take(3).collect();
    assert_eq!(
        lines,
        [
            "sisu: linker ld.mold not found on PATH; cc failed: exit status: 1",
            "fake cc: first line",
            "fake cc: second line",
        ],
        "{stderr}"
    );
    assert!(
        !stderr.lines().any(|line| line.starts_with("timings: lex")),
        "the front end ran: {stderr}"
    );
    assert_empty(&empty);
}

fn assert_empty(dir: &Path) {
    let left: Vec<_> = fs::read_dir(dir).expect("reads").collect();
    assert!(left.is_empty(), "sisu left {left:?}");
}

/// GIVEN a source file and an object file of the same stem in the same directory
/// WHEN `sisu build` runs with an empty `TMPDIR`
/// THEN it exits 0 and the object file is unchanged
/// AND `TMPDIR` is empty afterwards
#[test]
fn build_should_keep_an_existing_object_file_next_to_the_source() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    fs::write(dir.join("keep_object.sisu"), "fn main() {}\n").expect("writes");
    fs::write(dir.join("keep_object.o"), "not sisu's").expect("writes");
    let tmp = empty_dir("keep_object_tmp");
    let out = support::sisu(dir, "keep_object.sisu", &dir.join("keep_object"), &[])
        .env("TMPDIR", &tmp)
        .output()
        .expect("sisu starts");
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        fs::read_to_string(dir.join("keep_object.o")).expect("`keep_object.o` is still there"),
        "not sisu's"
    );
    assert_empty(&tmp);
}

/// GIVEN a source file
/// AND a `cc` on `PATH` that writes a line to stderr and exits 1
/// WHEN `sisu build` runs with an empty `TMPDIR`
/// THEN it exits 1 and says that `cc` failed
/// AND no object file is left in `TMPDIR` or next to the source
///
/// The test gives no `--linker`: `sisu` finds a missing linker before the compile, so the link
/// would not run.
#[test]
fn failed_link_should_leave_no_object_file() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    fs::write(dir.join("link_fails.sisu"), "fn main() {}\n").expect("writes");
    let output = empty_dir("link_fails").join("out");
    let tmp = empty_dir("link_fails_tmp");
    let bin = failing_cc("link_fails_path", "fake cc: the link fails");
    let out = support::sisu(dir, "link_fails.sisu", &output, &[])
        .env("TMPDIR", &tmp)
        .env("PATH", &bin)
        .env_remove("COMPILER_PATH")
        .output()
        .expect("sisu starts");
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("cc failed: "), "{stderr}");
    assert!(stderr.contains("fake cc: the link fails"), "{stderr}");
    assert_empty(&tmp);
    assert!(!dir.join("link_fails.o").exists());
}

/// Runs `sisu build <name>.sisu -o <name>` on `source` in the target tmp dir, after removing any
/// earlier `<name>`; returns the output and the executable's path.
fn build_tmp(name: &str, source: &str) -> (Output, PathBuf) {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    fs::write(dir.join(format!("{name}.sisu")), source).expect("writes");
    let exe = dir.join(name);
    // It is absent on the first run, so a failure here is expected and harmless.
    drop(fs::remove_file(&exe));
    let out = support::sisu(dir, &format!("{name}.sisu"), &exe, &[])
        .output()
        .expect("sisu starts");
    (out, exe)
}

/// The source of a chain of enums `E0` to `E<top>`, each with four fields of the one before.
/// A function builds a full value of each one, and `main` compares two values of `E<top>`.
#[cfg(target_os = "linux")]
fn wide_enum_source(top: usize) -> String {
    use std::fmt::Write as _;

    let mut source = String::from(
        "enum E0 {\n    A\n    V(i64, i64, i64, i64)\n}\nfn e0() -> E0 {\n    E0.V(1, 2, 3, 4)\n}\n",
    );
    for level in 1..=top {
        let below = level - 1;
        writeln!(
            source,
            "enum E{level} {{\n    A\n    V(E{below}, E{below}, E{below}, E{below})\n}}\n\
             fn e{level}() -> E{level} {{\n    E{level}.V(e{below}(), E{below}.A, E{below}.A, E{below}.A)\n}}"
        )
        .expect("writing to a `String` should not fail");
    }
    write!(
        source,
        "fn main() {{\n    print(e{top}() == e{top}())\n}}\n"
    )
    .expect("writing to a `String` should not fail");
    source
}

/// Builds `source` with `flags` and 1 GiB of address space, runs the program, and checks that
/// it exits 0 and prints `true`. `ulimit -v` has an effect on Linux only.
#[cfg(target_os = "linux")]
fn assert_builds_in_bounded_memory(name: &str, source: &str, flags: &[&str]) {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let file = dir.join(format!("{name}.sisu"));
    fs::write(&file, source).expect("writes");
    let exe = dir.join(name);
    // It is absent on the first run, so a failure here is expected and harmless.
    drop(fs::remove_file(&exe));
    let out = Command::new("sh")
        .args([
            "-c",
            r#"ulimit -c 0 && ulimit -v 1048576 && exec "$0" "$@""#,
        ])
        .arg(env!("CARGO_BIN_EXE_sisu"))
        .arg("build")
        .args(flags)
        .arg(&file)
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("sh starts");
    assert_eq!(
        out.status.code(),
        Some(0),
        "{:?}: {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    let run = Command::new(&exe).output().expect("the program starts");
    assert_eq!(run.status.code(), Some(0), "{:?}", run.status);
    assert_eq!(
        String::from_utf8_lossy(&run.stdout),
        "true\n",
        "the program should compare its value"
    );
}

/// GIVEN a chain of enums whose last one holds 171 KiB
/// WHEN `sisu build -O2` runs with 1 GiB of address space
/// THEN it exits 0, and the program prints `true`
#[cfg(target_os = "linux")]
#[test]
fn a_wide_enum_should_build_at_o2_in_bounded_memory() {
    assert_builds_in_bounded_memory("wide_enum_o2", &wide_enum_source(6), &["-O2"]);
}

/// GIVEN a chain of enums whose last one holds 683 KiB, too large for a frame under Valgrind
/// WHEN `sisu build` runs with 1 GiB of address space, at each optimization level
/// THEN it exits 0, and the program prints `true`
#[cfg(target_os = "linux")]
#[test]
fn a_very_wide_enum_should_build_and_run_in_bounded_memory() {
    let source = wide_enum_source(7);
    assert_builds_in_bounded_memory("very_wide_enum_o0", &source, &[]);
    assert_builds_in_bounded_memory("very_wide_enum_o2", &source, &["-O2"]);
}

/// GIVEN an enum with one variant of 10 000 `i64` fields
/// WHEN `sisu build -O2` runs with 1 GiB of address space
/// THEN it exits 0, and the program prints `true`
#[cfg(target_os = "linux")]
#[test]
fn a_variant_with_many_fields_should_build_at_o2_in_bounded_memory() {
    let fields = vec!["i64"; 10_000].join(", ");
    let source = format!(
        "enum W {{\n    A\n    V({fields})\n}}\nfn main() {{\n    let w = W.A\n    print(w == W.A)\n}}\n"
    );
    assert_builds_in_bounded_memory("wide_variant_o2", &source, &["-O2"]);
}

/// GIVEN a program that assigns to an immutable binding
/// WHEN `sisu build` runs on it
/// THEN it exits 1 and reports error `E0001`
/// AND no executable exists
#[test]
fn build_error_should_make_no_executable() {
    let (out, exe) = build_tmp(
        "build_error_makes_no_executable",
        "fn main() {\n    let n = 0\n    n = 1\n}\n",
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).starts_with("error[E0001]: cannot assign to `n`"));
    assert!(!exe.exists());
}

/// GIVEN a program that has a `mut` binding that is never reassigned
/// WHEN `sisu build` runs on it
/// THEN it exits 0 and reports warning `W0002`
/// AND the executable runs and prints 0
#[test]
fn build_warning_should_still_make_the_executable() {
    let (out, exe) = build_tmp(
        "build_warning_still_makes_the_executable",
        "fn main() {\n    let mut count = 0\n    print(count)\n}\n",
    );
    assert_eq!(out.status.code(), Some(0));
    assert!(
        String::from_utf8_lossy(&out.stderr)
            .starts_with("warning[W0002]: `count` is never reassigned")
    );
    let run = Command::new(exe).output().expect("the program starts");
    assert_eq!(String::from_utf8_lossy(&run.stdout), "0\n");
}

/// A program that prints `1`.
const PRINTS_1: &str = "fn main() {\n    print(1)\n}\n";
/// A program that prints `1`, then panics at 4:11 with `division by zero`. It prints first so
/// that a write of its stdout would change an empty `.out`.
const PRINTS_1_THEN_PANICS: &str =
    "fn main() {\n    print(1)\n    let z = 0\n    print(1 / z)\n}\n";

/// Runs `f`, which should panic, and returns its panic message.
fn panic_message(f: impl FnOnce()) -> String {
    let payload = panic::catch_unwind(AssertUnwindSafe(f)).expect_err("the call should panic");
    payload
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| payload.downcast_ref::<&str>().map(|s| (*s).to_string()))
        .expect("a panic message should be a string")
}

/// GIVEN a `run` case that has no `.out` file
/// WHEN the harness runs it in bless mode
/// THEN it panics and says to create the file empty
/// AND it creates no `.out` file
#[test]
fn bless_should_refuse_to_create_a_missing_out_file() {
    let dir = fixture(
        "bless_refuses_to_create_a_missing_out",
        &[("a.sisu", PRINTS_1)],
    );
    let message = panic_message(|| support::run(&dir.join("a.sisu"), true));
    assert!(message.contains("is missing; create it empty"), "{message}");
    assert!(!dir.join("a.out").exists());
}

/// GIVEN a `run` case that panics, with an empty `.out` file
/// WHEN the harness runs it in bless mode
/// THEN it panics and names the exit code 101
/// AND the `.out` file stays empty
#[test]
fn bless_should_not_write_after_a_wrong_exit_code() {
    let dir = fixture(
        "bless_never_writes_after_a_wrong_exit",
        &[("a.sisu", PRINTS_1_THEN_PANICS), ("a.out", "")],
    );
    let message = panic_message(|| support::run(&dir.join("a.sisu"), true));
    assert!(message.contains("Some(101)"), "{message}");
    assert_eq!(
        fs::read_to_string(dir.join("a.out")).expect("reads a.out"),
        ""
    );
}

/// GIVEN a case with the marker `o2-calls: main one 1`, where `-O2` inlines `one`
/// WHEN the harness runs it
/// THEN it panics and says that `-O2` keeps 0 calls to `one` in `main`
///
/// An `o2-calls` marker fails the case when the inliner folds the call away.
#[test]
fn o2_calls_marker_should_fail_when_the_inliner_folds_the_call_away() {
    let dir = fixture(
        "o2_calls_marker_fails_on_an_inlined_call",
        &[
            (
                "a.sisu",
                "// o2-calls: main one 1\nfn one() -> i64 { 1 }\n\nfn main() {\n    print(one())\n}\n",
            ),
            ("a.out", "1\n"),
        ],
    );
    let message = panic_message(|| support::run(&dir.join("a.sisu"), false));
    assert!(
        message.contains("-O2 keeps 0 calls to `one` in `main`, not 1"),
        "{message}"
    );
}

const DOWN: &str = "fn down(n: i64) -> i64 {\n    if n > 0 { down(n - 1) + 1 } else { 0 }\n}\n\n";

/// `main` calls `outer` twice, so `-O2` inlines it into `main` twice; in each copy `down(0)` has
/// folded to a constant and `down(5)` keeps its call.
const OUTER_CALLS_DOWN: &str = "fn outer() -> i64 {\n    down(0) + down(5)\n}\n\n\
     fn main() {\n    print(outer())\n    print(outer())\n}\n";

/// `fixture` with the case `// o2-calls: <markers>` and `DOWN`, `body`, whose run must print `out`.
fn o2_case(test: &str, markers: &str, body: &str, out: &str) -> PathBuf {
    fixture(
        test,
        &[
            ("a.sisu", &format!("// o2-calls: {markers}\n{DOWN}{body}")),
            ("a.out", out),
        ],
    )
}

/// GIVEN a case where `main` calls `outer` twice and `outer` calls `down(5)` once
/// WHEN the harness runs it with the marker `outer down 1` and then `outer down 2`
/// THEN the first run passes
/// AND the second run panics and says that `-O2` keeps 1 calls to `down` in `outer`
///
/// A marker counts the calls in the caller's own body: `outer` keeps one call to `down`, not
/// the two that its inlined copies in `main` add up to.
#[test]
fn o2_calls_marker_should_count_calls_in_the_callers_own_body() {
    let dir = o2_case(
        "o2_calls_marker_counts_inside_the_caller_1",
        "outer down 1",
        OUTER_CALLS_DOWN,
        "5\n5\n",
    );
    support::run(&dir.join("a.sisu"), false);
    let dir = o2_case(
        "o2_calls_marker_counts_inside_the_caller_2",
        "outer down 2",
        OUTER_CALLS_DOWN,
        "5\n5\n",
    );
    let message = panic_message(|| support::run(&dir.join("a.sisu"), false));
    assert!(
        message.contains("-O2 keeps 1 calls to `down` in `outer`, not 2"),
        "{message}"
    );
}

/// GIVEN a case with the markers `main outer 2` and `outer down 1`
/// WHEN the harness runs it
/// THEN it panics and says that `-O2` keeps 0 calls to `outer` in `main`
///
/// Each caller gets a build of its own. Keeping `outer` for its marker must not keep it for
/// `main`'s: a real build inlines `outer`, so `main` keeps no call to it.
#[test]
fn o2_calls_marker_should_keep_one_caller_at_a_time() {
    let dir = o2_case(
        "o2_calls_marker_keeps_one_caller_at_a_time",
        "main outer 2\n// o2-calls: outer down 1",
        OUTER_CALLS_DOWN,
        "5\n5\n",
    );
    let message = panic_message(|| support::run(&dir.join("a.sisu"), false));
    assert!(
        message.contains("-O2 keeps 0 calls to `outer` in `main`, not 2"),
        "{message}"
    );
}

/// GIVEN a case whose marker names a caller that takes parameters
/// WHEN the harness runs it
/// THEN it panics and says that the caller takes parameters
///
/// With `outer` kept as a function of its own, `outer(n)` holds a call to `down` that its real
/// call sites decide away, so a caller with parameters is rejected.
#[test]
fn o2_calls_marker_should_reject_a_caller_with_parameters() {
    let dir = o2_case(
        "o2_calls_marker_rejects_a_caller_with_parameters",
        "outer down 1",
        "fn outer(n: i64) -> i64 {\n    if n == 5 { down(n) } else { n }\n}\n\n\
         fn main() {\n    print(outer(1))\n    print(outer(10))\n}\n",
        "1\n10\n",
    );
    let message = panic_message(|| support::run(&dir.join("a.sisu"), false));
    assert!(
        message.contains("o2-calls caller `outer` takes parameters"),
        "{message}"
    );
}

/// GIVEN a case with the marker `main down 0`
/// WHEN the harness runs it
/// THEN it panics and says that the marker proves no call boundary
///
/// `down(0)` folds to a constant, so a count of 0 holds and proves nothing; it is rejected.
#[test]
fn o2_calls_marker_should_reject_a_count_of_zero() {
    let dir = o2_case(
        "o2_calls_marker_rejects_a_count_of_zero",
        "main down 0",
        "fn main() {\n    print(down(0))\n}\n",
        "0\n",
    );
    let message = panic_message(|| support::run(&dir.join("a.sisu"), false));
    assert!(message.contains("proves no call boundary"), "{message}");
}

/// GIVEN a case with two `// args:` lines
/// WHEN the harness reads its invocation
/// THEN it panics and says that the case has more than one `// args:` line
///
/// A case has one argument list, so a second `// args:` line is a mistake.
#[test]
#[should_panic(expected = "more than one `// args:` line")]
fn case_should_fail_when_it_has_two_args_lines() {
    let dir = fixture(
        "two_args_markers_fail",
        &[("a.sisu", "// args: a\n// args: b\nfn main() {}\n")],
    );
    support::Invocation::of(&dir.join("a.sisu"));
}

/// GIVEN a case whose marker has a misspelled caller, and a case whose marker has a misspelled
/// callee
/// WHEN the harness runs each
/// THEN each panics and says that there is no function with that name
#[test]
fn o2_calls_marker_should_name_a_function_that_does_not_exist() {
    for (test, marker, missing) in [
        (
            "o2_calls_marker_names_a_missing_caller",
            "outr down 1",
            "outr",
        ),
        (
            "o2_calls_marker_names_a_missing_callee",
            "outer dwn 1",
            "dwn",
        ),
    ] {
        let dir = o2_case(test, marker, OUTER_CALLS_DOWN, "5\n5\n");
        let message = panic_message(|| support::run(&dir.join("a.sisu"), false));
        assert!(
            message.contains(&format!("no function named `{missing}`")),
            "{message}"
        );
    }
}

/// GIVEN a case with the marker `o2-calls: main one`, which has no count
/// WHEN the harness runs it
/// THEN it panics and says that the marker is not `<caller> <callee> <count>`
#[test]
fn o2_calls_marker_should_be_rejected_without_a_count() {
    let dir = fixture(
        "o2_calls_marker_must_name_caller_callee_and_count",
        &[
            (
                "a.sisu",
                "// o2-calls: main one\nfn main() {\n    print(1)\n}\n",
            ),
            ("a.out", "1\n"),
        ],
    );
    let message = panic_message(|| support::run(&dir.join("a.sisu"), false));
    assert!(
        message.contains("is not `<caller> <callee> <count>`"),
        "{message}"
    );
}

/// A program whose `total` recurses to a run-time depth and calls `area` through a borrowed
/// `any Shape`. `-O2` keeps `total` and its one call through the table.
const ANY_TOTAL: &str = "interface Shape {\n    fn area(self) -> i64\n}\n\n\
     struct Sq: Shape {\n    fn area(self) -> i64 { 4 }\n}\n\n\
     struct Tri: Shape {\n    fn area(self) -> i64 { 3 }\n}\n\n\
     fn total(s: any Shape, n: i64) -> i64 {\n    if n > 0 { total(s, n - 1) + s.area() } else { 0 }\n}\n\n\
     fn main() {\n    let n = (read_line() ?? \"\").len() + 3\n    \
     let s: any Shape = if n % 2 == 0 { Sq() } else { Tri() }\n    print(total(s, n))\n}\n";

/// A program whose `once` has one call site and no recursion, so `-O2` inlines it.
const ANY_ONCE: &str = "interface Shape {\n    fn area(self) -> i64\n}\n\n\
     struct Sq: Shape {\n    fn area(self) -> i64 { 4 }\n}\n\n\
     fn once(s: any Shape) -> i64 {\n    s.area() + 1\n}\n\n\
     fn main() {\n    let s: any Shape = Sq()\n    print(once(s))\n}\n";

/// A program whose `total` makes an owned `any Shape` at each level: 2 calls of `area` and 2
/// releases in `-O2`.
const ANY_OWNED: &str = "interface Shape {\n    fn area(self) -> i64\n}\n\n\
     struct Sq: Shape {\n    fn area(self) -> i64 { 4 }\n}\n\n\
     struct Tri: Shape {\n    fn area(self) -> i64 { 3 }\n}\n\n\
     fn total(pick: bool, n: i64) -> i64 {\n    let s: any Shape = if pick { Sq() } else { Tri() }\n    \
     if n > 0 { total(pick, n - 1) + s.area() } else { s.area() }\n}\n\n\
     fn main() {\n    let n = (read_line() ?? \"\").len() + 3\n    print(total(n % 2 == 0, n))\n}\n";

/// `fixture` with the case `// o2-indirect-calls: <marker>` and `program`, whose run must print
/// `out`.
fn indirect_case(test: &str, marker: &str, program: &str, out: &str) -> PathBuf {
    fixture(
        test,
        &[
            (
                "a.sisu",
                &format!("// o2-indirect-calls: {marker}\n{program}"),
            ),
            ("a.out", out),
        ],
    )
}

/// GIVEN a case where `total` recurses to a run-time depth and calls `area` through a borrowed
/// `any Shape`, so `-O2` keeps one call through the table in `total`
/// WHEN the harness runs it with the marker `total 1` and then `total 2`
/// THEN the first run passes
/// AND the second run panics and says that `-O2` keeps 1 indirect calls in `total`
#[test]
fn o2_indirect_calls_marker_should_count_the_calls_through_a_table() {
    let dir = indirect_case(
        "o2_indirect_calls_marker_counts_the_table_calls_1",
        "total 1",
        ANY_TOTAL,
        "9\n",
    );
    support::run(&dir.join("a.sisu"), false);
    let dir = indirect_case(
        "o2_indirect_calls_marker_counts_the_table_calls_2",
        "total 2",
        ANY_TOTAL,
        "9\n",
    );
    let message = panic_message(|| support::run(&dir.join("a.sisu"), false));
    assert!(
        message.contains("-O2 keeps 1 indirect calls in `total`, not 2"),
        "{message}"
    );
}

/// GIVEN a case where `once` has one call site and no recursion, and calls `area` through an
/// `any Shape`
/// WHEN the harness runs it with the marker `once 1`
/// THEN it panics and says that `-O2` inlined or specialized `once`
#[test]
fn o2_indirect_calls_marker_should_fail_when_the_inliner_removes_the_function() {
    let dir = indirect_case(
        "o2_indirect_calls_marker_fails_on_an_inlined_function",
        "once 1",
        ANY_ONCE,
        "5\n",
    );
    let message = panic_message(|| support::run(&dir.join("a.sisu"), false));
    assert!(
        message.contains("-O2 inlined or specialized `once`, so its body is not its own"),
        "{message}"
    );
}

/// GIVEN a case where `down` recurses and makes only direct calls
/// WHEN the harness runs it with the marker `down 1`
/// THEN it panics and says that `-O2` keeps 0 indirect calls in `down`
///
/// A direct call is not an indirect call.
#[test]
fn o2_indirect_calls_marker_should_not_count_a_direct_call() {
    let dir = fixture(
        "o2_indirect_calls_marker_ignores_a_direct_call",
        &[
            (
                "a.sisu",
                &format!("// o2-indirect-calls: down 1\n{DOWN}{OUTER_CALLS_DOWN}"),
            ),
            ("a.out", "5\n5\n"),
        ],
    );
    let message = panic_message(|| support::run(&dir.join("a.sisu"), false));
    assert!(
        message.contains("-O2 keeps 0 indirect calls in `down`, not 1"),
        "{message}"
    );
}

/// GIVEN a case where `total` makes an owned `any Shape` at each level and calls `area` through it
/// WHEN the harness runs it with the marker `total 4`
/// THEN the run passes
///
/// The count holds the release of an owned `any` too: 2 calls of `area` and 2 releases.
#[test]
fn o2_indirect_calls_marker_should_count_the_release_of_an_owned_any() {
    let dir = indirect_case(
        "o2_indirect_calls_marker_counts_the_release",
        "total 4",
        ANY_OWNED,
        "12\n",
    );
    support::run(&dir.join("a.sisu"), false);
}

/// GIVEN a case with the marker `o2-indirect-calls: total 0`
/// WHEN the harness runs it
/// THEN it panics and says that the marker proves no indirect call
#[test]
fn o2_indirect_calls_marker_should_reject_a_count_of_zero() {
    let dir = indirect_case(
        "o2_indirect_calls_marker_rejects_a_count_of_zero",
        "total 0",
        ANY_TOTAL,
        "9\n",
    );
    let message = panic_message(|| support::run(&dir.join("a.sisu"), false));
    assert!(message.contains("proves no indirect call"), "{message}");
}

/// GIVEN a case with the marker `o2-indirect-calls: totl 1`, which names no function
/// WHEN the harness runs it
/// THEN it panics and says that there is no function named `totl`
#[test]
fn o2_indirect_calls_marker_should_name_a_function_that_does_not_exist() {
    let dir = indirect_case(
        "o2_indirect_calls_marker_names_a_missing_function",
        "totl 1",
        ANY_TOTAL,
        "9\n",
    );
    let message = panic_message(|| support::run(&dir.join("a.sisu"), false));
    assert!(message.contains("no function named `totl`"), "{message}");
}

/// GIVEN a case with the marker `o2-indirect-calls: total`, which has no count
/// WHEN the harness runs it
/// THEN it panics and says that the marker is not `<function> <count>`
#[test]
fn o2_indirect_calls_marker_should_be_rejected_without_a_count() {
    let dir = indirect_case(
        "o2_indirect_calls_marker_must_name_function_and_count",
        "total",
        ANY_TOTAL,
        "9\n",
    );
    let message = panic_message(|| support::run(&dir.join("a.sisu"), false));
    assert!(message.contains("is not `<function> <count>`"), "{message}");
}

/// GIVEN a case with the marker `o2-indirect-calls: total many`
/// WHEN the harness runs it
/// THEN it panics and says that the count is not a number
#[test]
fn o2_indirect_calls_marker_should_reject_a_count_that_is_not_a_number() {
    let dir = indirect_case(
        "o2_indirect_calls_marker_rejects_a_count_that_is_not_a_number",
        "total many",
        ANY_TOTAL,
        "9\n",
    );
    let message = panic_message(|| support::run(&dir.join("a.sisu"), false));
    assert!(message.contains("count is not a number"), "{message}");
}

/// GIVEN lines of LLVM IR, from `-O2` builds of Sisu programs
/// WHEN the harness asks whether each line holds a call through a pointer
/// THEN only a call whose target is a `%` value does
///
/// A direct call, an intrinsic, a `call` in a name, a label and a `br` do not.
#[test]
fn indirect_call_matcher_should_take_only_a_call_through_a_pointer() {
    for (line, want) in [
        ("  call void %pointer(ptr %a, ptr nonnull %out17)", true),
        (
            "  tail call void %pointer.i.i(ptr nonnull %object.i), !inline_history !7",
            true,
        ),
        ("  %dyn = tail call i64 %pointer(ptr %x)", true),
        ("  %r = tail call range(i64 0, 6) i64 %p(i64 1)", true),
        (
            "  %call = tail call fastcc i64 @sisu.total({ ptr, ptr } %0, i64 %checked)",
            false,
        ),
        (
            "  %call1.i.i = tail call fastcc range(i64 -9223372036854775806, \
             -9223372036854775808) i64 @sisu.down(i64 5)",
            false,
        ),
        (
            "  %x = call { i64, i1 } @llvm.sadd.with.overflow.i64(i64 %a, i64 1)",
            false,
        ),
        (
            "call:                                             ; preds = %call",
            false,
        ),
        ("  br label %call", false),
    ] {
        assert_eq!(support::is_indirect_call(line), want, "{line}");
    }
}

/// GIVEN the IR of a module that defines `@sisu.walk.specialized.1`
/// WHEN the harness asks whether `walk` has a specialized clone
/// THEN it does, in a plain name and in a quoted name
/// AND `walk2`, `other` and a call of the clone do not
#[test]
fn specialized_clone_check_should_find_a_definition_of_a_clone() {
    let plain = "define internal i64 @sisu.walk.specialized.1(i64 %0) {\n  ret i64 %0\n}\n";
    let quoted = "define internal i64 @\"sisu.walk.specialized.2\"(i64 %0) {\n  ret i64 %0\n}\n";
    let call = "define i64 @sisu.main() {\n  %r = call i64 @sisu.walk.specialized.1(i64 1)\n}\n";
    assert!(support::has_specialized_clone(plain, "walk"));
    assert!(support::has_specialized_clone(quoted, "walk"));
    assert!(!support::has_specialized_clone(plain, "walk2"));
    assert!(!support::has_specialized_clone(plain, "other"));
    assert!(!support::has_specialized_clone(call, "walk"));
}

/// A `#!/bin/sh` script with the body `body` in `dir`, in place of the `valgrind` program.
fn valgrind_stub(dir: &Path, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let stub = dir.join("stub");
    fs::write(&stub, format!("#!/bin/sh\n{body}\n")).expect("writes the stub");
    fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).expect("makes the stub run");
    stub
}

/// A `tests/run` case that prints 1.
const PASSING_CASE: [(&str, &str); 2] = [
    ("a.sisu", "fn main() {\n    print(1)\n}\n"),
    ("a.out", "1\n"),
];

/// A program whose function calls itself and adds 1 to the result. `-O0` keeps each call, so its
/// stack overflows. `-O2` makes the recursion an endless loop (probed), so it must not run first.
const RECURSES: &str =
    "fn dive(n: i64) -> i64 {\n    dive(n + 1) + 1\n}\n\nfn main() {\n    print(dive(0))\n}\n";

/// GIVEN a run case whose function calls itself without end
/// WHEN the output test runs it
/// THEN it panics, names the `O0` executable and says that a signal stopped it
#[test]
fn run_case_should_fail_on_a_signal_and_name_the_executable() {
    let dir = fixture(
        "run_case_fails_on_a_signal",
        &[("a.sisu", RECURSES), ("a.out", "")],
    );
    let message = panic_message(|| support::run(&dir.join("a.sisu"), false));
    assert!(message.contains("/O0"), "{message}");
    assert!(message.contains(": signal: "), "{message}");
}

/// GIVEN a run case whose .out file is wrong
/// WHEN the memory test runs it (it has no bless mode)
/// THEN it fails and names the asan-O0 executable
/// AND the .out file is unchanged
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "names an ASan build, and ASan runs only on Linux"
)]
fn memory_case_should_fail_on_a_wrong_out_file_and_write_nothing() {
    let dir = fixture(
        "memory_case_fails_on_a_wrong_out",
        &[("a.sisu", PASSING_CASE[0].1), ("a.out", "wrong\n")],
    );
    let message = panic_message(|| support::memory(&dir.join("a.sisu")));
    assert!(message.contains("asan-O0"), "{message}");
    assert_eq!(
        fs::read_to_string(dir.join("a.out")).expect("reads a.out"),
        "wrong\n"
    );
}

/// GIVEN a run case that recurses without end
/// WHEN the memory test runs it
/// THEN it fails with the `ASan` report of asan-O0, which holds stack-overflow
///
/// A plain run first would die by signal 11, with no report.
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "reads ASan's output, and ASan runs only on Linux"
)]
fn memory_case_should_show_the_asan_report_of_a_stack_overflow() {
    let dir = fixture(
        "memory_case_shows_the_asan_report_of_a_stack_overflow",
        &[("a.sisu", RECURSES), ("a.out", "")],
    );
    let message = panic_message(|| support::memory(&dir.join("a.sisu")));
    assert!(message.contains("asan-O0"), "{message}");
    assert!(message.contains("stack-overflow"), "{message}");
}

/// GIVEN an infinite-recursion program run with `sisu run --sanitize address`
/// WHEN it exits non-zero with a stack-overflow report
/// THEN stderr holds `AddressSanitizer` and `TMPDIR` is empty after exit
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "ASan works only on Linux")]
fn sanitized_run_should_pass_on_the_report_and_the_exit_code() {
    let tmp = empty_dir("sanitized_run_report_tmp");
    let out = sanitized_command(env!("CARGO_BIN_EXE_sisu"))
        .current_dir(env!("CARGO_TARGET_TMPDIR"))
        .env("TMPDIR", &tmp)
        .args(["run", "--no-cache", "--sanitize", "address", "-e", RECURSES])
        .output()
        .expect("sisu starts");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_ne!(out.status.code(), Some(0), "{stderr}");
    assert!(stderr.contains("AddressSanitizer"), "{stderr}");
    let left: Vec<_> = fs::read_dir(&tmp)
        .expect("reads TMPDIR")
        .map(|entry| entry.expect("reads an entry").file_name())
        .collect();
    assert_eq!(left, Vec::<OsString>::new());
}

/// GIVEN a passing run case and a stub in place of Valgrind
/// WHEN the memory test runs it
/// THEN the stub starts once, on the O2 executable of the memory build directory
/// AND the O2 executable does not link mimalloc
///
/// The stub logs its arguments and then runs the program that it gets.
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "reads Valgrind's output, and Valgrind runs only on Linux"
)]
fn memory_case_should_run_valgrind_once_on_the_system_o2_build() {
    let dir = fixture("memory_case_runs_valgrind_once_on_o2", &PASSING_CASE);
    let source = dir.join("a.sisu");
    let log = dir.join("log");
    let stub = valgrind_stub(
        &dir,
        &format!("echo \"$*\" >> '{}'; shift 3; exec \"$@\"", log.display()),
    );
    support::memory_with(&source, &stub);
    let log = fs::read_to_string(log).expect("reads the log");
    let lines: Vec<&str> = log.lines().collect();
    let o2 = support::memory_path(&source).join("O2");
    assert_eq!(lines.len(), 1, "{log}");
    assert!(lines[0].ends_with(&*o2.to_string_lossy()), "{log}");
    support::refuse_mimalloc(&o2);
}

/// GIVEN a passing run case, and a program in place of Valgrind that prints the right stdout and
/// exits 1
/// WHEN the memory test runs the case with that program
/// THEN it panics and names the `O2` executable
///
/// The stub prints the right stdout, so only the check of the exit code can fail.
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "reads Valgrind's output, and Valgrind runs only on Linux"
)]
fn memory_case_should_name_the_o2_build_after_a_valgrind_failure() {
    let dir = fixture(
        "memory_case_names_o2_after_a_valgrind_failure",
        &PASSING_CASE,
    );
    let stub = valgrind_stub(&dir, "echo 1; exit 1");
    let message = panic_message(|| support::memory_with(&dir.join("a.sisu"), &stub));
    assert!(message.contains("/O2: "), "{message}");
}

/// GIVEN a run case that writes `1` to standard error, with an empty .out file and a right .err
/// file
/// WHEN the memory test runs it, and runs it again after the .err file changes to `2`
/// THEN the first run passes
/// AND the second run fails and names the asan-O0 executable
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "names an ASan build, and ASan runs only on Linux"
)]
fn memory_case_should_compare_stderr_with_the_err_file() {
    let dir = fixture(
        "memory_case_compares_stderr_with_the_err_file",
        &[
            ("a.sisu", "fn main() {\n    eprint(1)\n}\n"),
            ("a.out", ""),
            ("a.err", "1\n"),
        ],
    );
    let source = dir.join("a.sisu");
    support::memory(&source);
    fs::write(dir.join("a.err"), "2\n").expect("writes a.err");
    let message = panic_message(|| support::memory(&source));
    assert!(message.contains("asan-O0"), "{message}");
}

/// GIVEN a run case with a .in file and an args line, whose program prints its input and its
/// argument
/// WHEN the memory test runs it with the right .out file, and again with a wrong one
/// THEN the first run passes
/// AND the second run fails and shows the input and the argument on stdout
#[test]
fn memory_case_should_give_each_run_the_input_and_the_arguments() {
    let dir = fixture(
        "memory_case_gives_the_input_and_the_arguments",
        &[
            (
                "a.sisu",
                "// args: x\nfn main(args: [string]) {\n    while let line = read_line() {\n        \
                 print(line)\n    }\n    for a in args {\n        print(a)\n    }\n}\n",
            ),
            ("a.in", "in\n"),
            ("a.out", "in\nx\n"),
        ],
    );
    let source = dir.join("a.sisu");
    support::memory(&source);
    fs::write(dir.join("a.out"), "wrong\n").expect("writes a.out");
    let message = panic_message(|| support::memory(&source));
    assert!(message.contains(r#""in\nx\n""#), "{message}");
}

/// GIVEN a run case that has no .out file
/// WHEN the memory test runs it
/// THEN it panics and names the .out file
/// AND no .out file exists afterwards
#[test]
fn memory_case_should_fail_without_an_out_file() {
    let dir = fixture("memory_case_fails_without_an_out", &[("a.sisu", PRINTS_1)]);
    let message = panic_message(|| support::memory(&dir.join("a.sisu")));
    assert!(message.contains("a.out is missing"), "{message}");
    assert!(!dir.join("a.out").exists());
}

/// GIVEN one passing run case
/// WHEN its output test and its memory test run at the same time
/// THEN both pass
/// AND each build directory holds its own executables
///
/// A shared directory would hold all six names, so the exact lists fail it whatever the timing.
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "the memory test builds ASan and Valgrind executables on Linux only"
)]
fn output_and_memory_tests_should_keep_their_builds_apart_when_run_at_once() {
    let dir = fixture("output_and_memory_builds_apart", &PASSING_CASE);
    let source = dir.join("a.sisu");
    thread::scope(|scope| {
        scope.spawn(|| support::run(&source, false));
        scope.spawn(|| support::memory(&source));
    });
    let (output, memory) = (support::case_path(&source), support::memory_path(&source));
    assert_ne!(output, memory);
    assert_eq!(file_names(&output), ["O0", "O2-mimalloc"]);
    assert_eq!(file_names(&memory), ["O2", "asan-O0", "asan-O2", "asan-rc"]);
}

/// GIVEN a C program that allocates and leaks one block
/// WHEN `Invocation::run_asan` runs it under hostile `ASan` and `LSan` environment settings
/// THEN it fails and reports a `LeakSanitizer` leak
#[test]
#[ignore = "started by asan_runs_should_replace_the_asan_options_of_the_environment"]
fn leak_case_should_fail_when_started_by_the_environment_test() {
    let dir = empty_dir("leak_case_fails_when_started_by_the_environment_test");
    let src = dir.join("leak.c");
    let exe = dir.join("leak");
    fs::write(
        &src,
        "#include <stdlib.h>\nstatic void leak(void) { volatile char *p = (volatile char *)malloc(16); if (p) p[0] = 1; }\nint main(void) { leak(); return 0; }\n",
    )
    .expect("should write leak source");
    let compile = Command::new("cc")
        .args(["-fsanitize=address", "-g", "-o"])
        .arg(&exe)
        .arg(&src)
        .output()
        .expect("should run cc");
    assert!(
        compile.status.success(),
        "cc failed: {}",
        String::from_utf8_lossy(&compile.stderr)
    );
    let out = support::Invocation::new(Vec::new(), Vec::new()).run_asan(&exe);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "expected leak failure: {stderr}");
    assert!(stderr.contains("LeakSanitizer"), "{stderr}");
}

/// GIVEN the environment has `ASAN_OPTIONS=detect_leaks=0` and `LSAN_OPTIONS=suppressions=<file>`,
/// where the file holds `leak:*`
/// WHEN a test binary runs a leaking binary through `Invocation::run_asan`
/// THEN the harness still reports a `LeakSanitizer` leak
///
/// The test starts its own binary with the variables, so that no test changes its own
/// environment. If the harness kept `ASAN_OPTIONS`, or kept `LSAN_OPTIONS`, the leak would pass,
/// and the test that it starts would fail.
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "ASan works only on Linux")]
fn asan_runs_should_replace_the_asan_options_of_the_environment() {
    let dir = empty_dir("asan_runs_replace_the_asan_options");
    let suppressions = dir.join("suppressions");
    fs::write(&suppressions, "leak:*\n").expect("should write the suppressions");
    let out = Command::new(std::env::current_exe().expect("should find the test binary"))
        .args([
            "--exact",
            "leak_case_should_fail_when_started_by_the_environment_test",
            "--ignored",
        ])
        .env("ASAN_OPTIONS", "detect_leaks=0")
        .env(
            "LSAN_OPTIONS",
            format!("suppressions={}", suppressions.display()),
        )
        .output()
        .expect("should start the test binary");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(0), "{stdout}");
    assert!(stdout.contains("1 passed"), "{stdout}");
}

/// GIVEN a `run_fail` case that has an `.out` file and no `.err` file
/// WHEN the harness runs it in bless mode
/// THEN it panics and says that the `.err` file is missing
/// AND the `.out` file is unchanged and no `.err` file exists
///
/// Bless writes a `run_fail` case's files all or nothing: a missing `.err` leaves `.out` as it was.
#[test]
fn bless_should_write_neither_file_when_one_is_missing() {
    let dir = fixture(
        "bless_writes_neither_file_when_one_is_missing",
        &[("a.sisu", PRINTS_1_THEN_PANICS), ("a.out", "")],
    );
    let message = panic_message(|| support::run_fail(&dir.join("a.sisu"), true));
    assert!(message.contains("a.err is missing"), "{message}");
    assert_eq!(
        fs::read_to_string(dir.join("a.out")).expect("reads a.out"),
        ""
    );
    assert!(!dir.join("a.err").exists());
}

/// GIVEN a diagnostics case whose program reports no diagnostic, with an empty `.err` file
/// WHEN the harness runs it in bless mode
/// THEN it panics and says that the program reports no diagnostic
/// AND the `.err` file stays empty
///
/// A program that reports nothing is no diagnostics case, whatever its `.err` holds.
#[test]
fn diagnostics_case_should_be_rejected_when_the_program_reports_nothing() {
    let dir = fixture(
        "diagnostics_rejects_a_clean_program",
        &[("a.sisu", "fn main() {}\n"), ("a.err", "")],
    );
    let message = panic_message(|| support::diagnostics(&dir.join("a.sisu"), true));
    assert!(message.contains("reports no diagnostic"), "{message}");
    assert_eq!(
        fs::read_to_string(dir.join("a.err")).expect("reads a.err"),
        ""
    );
}

/// GIVEN a `run` case with a wrong `.out` file
/// WHEN the harness runs it without bless and then with bless
/// THEN the first run panics and leaves the file as it was
/// AND the second run writes the right output, and a run without bless then passes
///
/// Without bless a wrong `.out` fails and stays as it was; bless rewrites it, and the run then
/// passes without bless.
#[test]
fn bless_should_rewrite_a_wrong_out_file() {
    let dir = fixture(
        "bless_rewrites_an_existing_out",
        &[("a.sisu", PRINTS_1), ("a.out", "wrong\n")],
    );
    let source = dir.join("a.sisu");
    let message = panic_message(|| support::run(&source, false));
    assert!(message.contains("SISU_BLESS=1"), "{message}");
    assert_eq!(
        fs::read_to_string(dir.join("a.out")).expect("reads a.out"),
        "wrong\n"
    );
    support::run(&source, true);
    assert_eq!(
        fs::read_to_string(dir.join("a.out")).expect("reads a.out"),
        "1\n"
    );
    support::run(&source, false);
}

/// A program that prints `1` and writes `2` to standard error.
const PRINTS_1_EPRINTS_2: &str = "fn main() {\n    print(1)\n    eprint(2)\n}\n";

/// GIVEN a `run` case that writes to standard error, with a wrong `.err` file, and the same program
/// with no `.err` file
/// WHEN the harness runs the first without bless, with bless, and without bless again, and runs the
/// second
/// THEN the first run panics and leaves the file, then bless writes the right text and the next run
/// passes
/// AND the second case panics and says that it has no `.err` file
///
/// A `run` case that writes to standard error needs its `.err`: a wrong one fails and stays as it
/// was, bless rewrites it, and the run then passes. Without one the stderr must be empty.
#[test]
fn run_case_should_check_and_bless_its_err_file() {
    let dir = fixture(
        "run_err_lifecycle",
        &[
            ("a.sisu", PRINTS_1_EPRINTS_2),
            ("a.out", "1\n"),
            ("a.err", "wrong\n"),
            ("b.sisu", PRINTS_1_EPRINTS_2),
            ("b.out", "1\n"),
        ],
    );
    let source = dir.join("a.sisu");
    let message = panic_message(|| support::run(&source, false));
    assert!(message.contains("SISU_BLESS=1"), "{message}");
    assert_eq!(
        fs::read_to_string(dir.join("a.err")).expect("reads a.err"),
        "wrong\n"
    );
    support::run(&source, true);
    assert_eq!(
        fs::read_to_string(dir.join("a.err")).expect("reads a.err"),
        "2\n"
    );
    support::run(&source, false);
    let message = panic_message(|| support::run(&dir.join("b.sisu"), false));
    assert!(message.contains("has no `.err` file"), "{message}");
}

/// GIVEN a directory with the case `a` and `ghost.out`, which has no `ghost.sisu`
/// WHEN `orphans` lists the directory
/// THEN it returns one message, which names `ghost.out`
#[test]
fn orphans_should_list_an_out_file_without_a_source() {
    let dir = fixture(
        "orphan_out_fails",
        &[("a.sisu", PRINTS_1), ("a.out", "1\n"), ("ghost.out", "1\n")],
    );
    let messages = support::orphans(&dir, &["out"]);
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert!(messages[0].contains("ghost.out"), "{messages:?}");
}

/// GIVEN a `run` case with a file `notes.txt` beside it
/// WHEN `orphans` lists the directory
/// THEN it returns one message, which names `notes.txt`
#[test]
fn orphans_should_list_a_file_of_an_unknown_type() {
    let dir = fixture(
        "stray_file_type_fails",
        &[("notes.sisu", PRINTS_1), ("notes.txt", "")],
    );
    let messages = support::orphans(&dir, &support::RUN_EXPECTATIONS);
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert!(messages[0].contains("notes.txt"), "{messages:?}");
}

/// GIVEN a `run` case with a `.json` file beside it
/// WHEN `orphans` lists the directory
/// THEN it returns one message, which names `a.json`
///
/// A `.json` beside a `run` case is never read, so it is listed like an orphan.
#[test]
fn orphans_should_list_a_json_file_beside_a_run_case() {
    let dir = fixture(
        "expectation_of_another_mode_fails",
        &[("a.sisu", PRINTS_1), ("a.out", "1\n"), ("a.json", "")],
    );
    let messages = support::orphans(&dir, &support::RUN_EXPECTATIONS);
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert!(messages[0].contains("a.json"), "{messages:?}");
}

/// GIVEN a `run` case with a hidden file `.ghost.out` beside it
/// WHEN `orphans` lists the directory
/// THEN it returns one message, which names `.ghost.out`
///
/// The harness never lists a hidden file, so only the listing of the directory finds it.
#[test]
fn orphans_should_list_a_hidden_file_beside_a_case() {
    let dir = fixture(
        "hidden_file_fails",
        &[
            ("a.sisu", PRINTS_1),
            ("a.out", "1\n"),
            (".ghost.out", "1\n"),
        ],
    );
    let messages = support::orphans(&dir, &["out"]);
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert!(messages[0].contains(".ghost.out"), "{messages:?}");
}

/// GIVEN a directory with the case `a`, a file `notes.txt` and a hidden file `.ghost.out`
/// WHEN `orphans` lists the directory
/// THEN it returns two messages, and they name `.ghost.out` and `notes.txt`
#[test]
fn orphans_should_list_every_bad_entry_of_a_directory() {
    let dir = fixture(
        "every_bad_entry_listed",
        &[
            ("a.sisu", PRINTS_1),
            ("a.out", "1\n"),
            ("notes.txt", ""),
            (".ghost.out", "1\n"),
        ],
    );
    let messages = support::orphans(&dir, &["out"]);
    assert_eq!(messages.len(), 2, "{messages:?}");
    assert!(messages[0].contains(".ghost.out"), "{messages:?}");
    assert!(messages[1].contains("notes.txt"), "{messages:?}");
}

/// GIVEN a directory with the case `a` and a subdirectory `sub`
/// WHEN `orphans` lists the directory
/// THEN it returns one message, which names `sub` as a directory
///
/// A case directory is flat, so a case inside `sub` would go unchecked.
#[test]
fn orphans_should_reject_a_subdirectory() {
    let dir = fixture(
        "subdirectory_rejected",
        &[
            ("a.sisu", PRINTS_1),
            ("a.out", "1\n"),
            ("sub/b.sisu", PRINTS_1),
        ],
    );
    let messages = support::orphans(&dir, &["out"]);
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert!(messages[0].contains("sub is a directory"), "{messages:?}");
}

/// GIVEN a directory with `a.out` and no `.sisu` file
/// WHEN `orphans` lists the directory
/// THEN it panics and says that the directory holds no case
///
/// A wrong path would otherwise list no entry and pass.
#[test]
#[should_panic(expected = "holds no `.sisu` case")]
fn orphans_should_fail_for_a_directory_with_no_case() {
    let dir = fixture("directory_with_no_case", &[("a.out", "1\n")]);
    support::orphans(&dir, &["out"]);
}

/// GIVEN cases named `dup` in `run`, in `run-fail`, in `run/a_b` and in `run/a/b`
/// WHEN the harness runs them at the same time
/// THEN every case passes
///
/// Same-named cases in different directories, run at once, must not share an executable: one
/// in each mode, and two whose paths differ only in `a_b` against `a/b`.
#[test]
fn same_named_cases_should_not_share_an_executable_when_run_at_once() {
    let dir = fixture(
        "same_name_in_two_modes",
        &[
            ("run/dup.sisu", PRINTS_1),
            ("run/dup.out", "1\n"),
            ("run/a_b/dup.sisu", PRINTS_1),
            ("run/a_b/dup.out", "1\n"),
            ("run/a/b/dup.sisu", PRINTS_1_THEN_PANICS),
            ("run/a/b/dup.out", "1\n"),
            (
                "run/a/b/dup.err",
                "sisu: panic at dup.sisu:4:11: division by zero\n",
            ),
            ("run-fail/dup.sisu", PRINTS_1_THEN_PANICS),
            ("run-fail/dup.out", "1\n"),
            (
                "run-fail/dup.err",
                "sisu: panic at dup.sisu:4:11: division by zero\n",
            ),
        ],
    );
    thread::scope(|scope| {
        scope.spawn(|| support::run(&dir.join("run/dup.sisu"), false));
        scope.spawn(|| support::run_fail(&dir.join("run-fail/dup.sisu"), false));
        scope.spawn(|| support::run(&dir.join("run/a_b/dup.sisu"), false));
        scope.spawn(|| support::run_fail(&dir.join("run/a/b/dup.sisu"), false));
    });
}

/// GIVEN the programs `life`, `copies` and `loops`
/// WHEN each is built twice with `-O2`, at two different output paths
/// THEN the two executables of each program have the same bytes
///
/// Each program builds to the same bytes twice, at two different output paths. Their file names
/// match, because macOS's linker signs each executable under its file name.
#[test]
fn builds_should_give_the_same_bytes_at_two_output_paths() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    for name in ["life", "copies", "loops"] {
        let [a, b] = ["a", "b"].map(|build| {
            let build_dir = dir.join(format!("deterministic-{build}"));
            fs::create_dir_all(&build_dir).expect("creates the build directory");
            let exe = build_dir.join(name);
            support::compile(Path::new(RUN), name, &exe, &["-O2"]);
            fs::read(&exe).expect("reads the build")
        });
        assert!(a == b, "{name}.sisu: two -O2 builds differ");
    }
}

/// Generated `i64`, `u8` and `bool` expressions, which Sisu at O0 and `-O2` must print as Rust
/// computes them.
mod arithmetic {
    use std::fmt;
    use std::process::Command;

    use super::compile_tmp;

    /// Xorshift64: fixed seeds give the same expressions on every run.
    struct XorShift(u64);

    impl XorShift {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn pick<T: Copy>(&mut self, items: &[T]) -> T {
            let len = u64::try_from(items.len()).expect("a slice length fits u64");
            items[usize::try_from(self.next() % len).expect("an index below a length fits usize")]
        }
    }

    #[derive(Clone, Copy)]
    enum Ty {
        I64,
        U8,
        Bool,
    }

    #[derive(Clone, Copy)]
    enum Value {
        I64(i64),
        U8(u8),
        Bool(bool),
    }

    impl Value {
        /// An integer as `i64`, which holds every `u8` and keeps its order.
        fn int(self) -> i64 {
            match self {
                Value::I64(n) => n,
                Value::U8(n) => n.into(),
                Value::Bool(_) => panic!("a generated integer operand is a bool"),
            }
        }

        fn truth(self) -> bool {
            match self {
                Value::Bool(b) => b,
                _ => panic!("a generated condition is not a bool"),
            }
        }
    }

    impl fmt::Display for Value {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            match self {
                Value::I64(n) => write!(f, "{n}"),
                Value::U8(n) => write!(f, "{n}"),
                Value::Bool(b) => write!(f, "{b}"),
            }
        }
    }

    const ARITH: [&str; 5] = ["+", "-", "*", "/", "%"];
    const COMPARE: [&str; 6] = ["==", "!=", "<", "<=", ">", ">="];
    /// Literals near the overflow edges, beside the small ones.
    const BIG: [i64; 5] = [i64::MAX, i64::MAX - 1, 1 << 32, 1 << 62, 3_037_000_499];

    enum Expr {
        Lit(Value),
        Neg(Box<Expr>),
        /// `+ - * / %`, both sides `i64` or both `u8`.
        Arith(&'static str, Box<Expr>, Box<Expr>),
        /// `== != < <= > >=`, both sides `i64` or both `u8`.
        Compare(&'static str, Box<Expr>, Box<Expr>),
        /// `&&` or `||`.
        Logic(&'static str, Box<Expr>, Box<Expr>),
        If(Box<Expr>, Box<Expr>, Box<Expr>),
    }

    /// `a op b` with Rust's checked arithmetic: truncating `/`, `%` with the dividend's sign.
    fn arith(op: &str, a: i64, b: i64) -> Option<i64> {
        match op {
            "+" => a.checked_add(b),
            "-" => a.checked_sub(b),
            "*" => a.checked_mul(b),
            "/" => a.checked_div(b),
            "%" => a.checked_rem(b),
            _ => unreachable!("not an arithmetic operator: {op}"),
        }
    }

    impl Expr {
        /// The Sisu source, every operator in parentheses so no precedence or chaining applies.
        fn render(&self) -> String {
            match self {
                Expr::Lit(Value::I64(n)) if *n < 0 => format!("(-{})", n.unsigned_abs()),
                Expr::Lit(Value::U8(n)) => format!("u8({n})"),
                Expr::Lit(v) => v.to_string(),
                Expr::Neg(e) => format!("(-{})", e.render()),
                Expr::Arith(op, l, r) | Expr::Compare(op, l, r) | Expr::Logic(op, l, r) => {
                    format!("({} {op} {})", l.render(), r.render())
                }
                Expr::If(c, a, b) => format!(
                    "(if {} {{ {} }} else {{ {} }})",
                    c.render(),
                    a.render(),
                    b.render()
                ),
            }
        }

        /// The value, or `None` where Sisu panics: overflow or division by zero. `&&`, `||`
        /// and `if` evaluate only what Sisu does.
        fn eval(&self) -> Option<Value> {
            Some(match self {
                Expr::Lit(v) => *v,
                Expr::Neg(e) => Value::I64(e.eval()?.int().checked_neg()?),
                Expr::Arith(op, l, r) => {
                    let (l, r) = (l.eval()?, r.eval()?);
                    let n = arith(op, l.int(), r.int())?;
                    match l {
                        Value::U8(_) => Value::U8(u8::try_from(n).ok()?),
                        _ => Value::I64(n),
                    }
                }
                Expr::Compare(op, l, r) => {
                    let (l, r) = (l.eval()?.int(), r.eval()?.int());
                    Value::Bool(match *op {
                        "==" => l == r,
                        "!=" => l != r,
                        "<" => l < r,
                        "<=" => l <= r,
                        ">" => l > r,
                        ">=" => l >= r,
                        _ => unreachable!("not a comparison: {op}"),
                    })
                }
                Expr::Logic(op, l, r) => {
                    let l = l.eval()?.truth();
                    // `&&` stops at false, `||` at true.
                    if l == (*op == "||") {
                        Value::Bool(l)
                    } else {
                        r.eval()?
                    }
                }
                Expr::If(c, a, b) => {
                    if c.eval()?.truth() {
                        a.eval()?
                    } else {
                        b.eval()?
                    }
                }
            })
        }

        /// An expression of type `ty`, at most `depth` operators deep.
        fn generate(rng: &mut XorShift, ty: Ty, depth: u32) -> Expr {
            let boxed = |rng: &mut XorShift, ty| Box::new(Expr::generate(rng, ty, depth - 1));
            // A leaf at depth 0, and one time in four above it.
            let choice = if depth == 0 || rng.next().is_multiple_of(4) {
                0
            } else {
                1 + rng.next() % 3
            };
            match (ty, choice) {
                (Ty::I64, 0) => Expr::Lit(Value::I64(if rng.next().is_multiple_of(4) {
                    let big = rng.pick(&BIG);
                    if rng.next().is_multiple_of(2) {
                        big
                    } else {
                        -big
                    }
                } else {
                    i64::try_from(rng.next() % 41).expect("below 41 fits i64") - 20
                })),
                (Ty::U8, 0) => Expr::Lit(Value::U8(rng.pick(&[0, 1, 2, 3, 7, 16, 100, 200, 255]))),
                (Ty::Bool, 0) => Expr::Lit(Value::Bool(rng.next().is_multiple_of(2))),
                (Ty::I64, 1) => Expr::Neg(boxed(rng, Ty::I64)),
                (Ty::I64 | Ty::U8, 1 | 2) => {
                    Expr::Arith(rng.pick(&ARITH), boxed(rng, ty), boxed(rng, ty))
                }
                (Ty::Bool, 1) => {
                    let operands = rng.pick(&[Ty::I64, Ty::U8]);
                    Expr::Compare(
                        rng.pick(&COMPARE),
                        boxed(rng, operands),
                        boxed(rng, operands),
                    )
                }
                (Ty::Bool, 2) => {
                    Expr::Logic(rng.pick(&["&&", "||"]), boxed(rng, ty), boxed(rng, ty))
                }
                _ => Expr::If(boxed(rng, Ty::Bool), boxed(rng, ty), boxed(rng, ty)),
            }
        }
    }

    /// GIVEN generated `i64`, `u8` and `bool` expressions from four seeds
    /// WHEN one program that prints them is built and run, with and without `-O2`
    /// THEN it exits 0 and prints the line that Rust computes for each expression
    ///
    /// Fifty expressions per seed, each regenerated until Rust can evaluate it, printed by one
    /// program, which both builds must run to exactly the lines Rust computes.
    #[test]
    fn generated_arithmetic_should_print_what_rust_computes() {
        for seed in 1..=4 {
            let mut rng = XorShift(seed);
            let exprs: Vec<(String, Value)> = (0..50)
                .map(|i| {
                    let ty = [Ty::I64, Ty::U8, Ty::Bool][i % 3];
                    loop {
                        let e = Expr::generate(&mut rng, ty, 4);
                        if let Some(value) = e.eval() {
                            break (e.render(), value);
                        }
                    }
                })
                .collect();
            let prints: Vec<String> = exprs
                .iter()
                .map(|(src, _)| format!("    print({src})"))
                .collect();
            let source = format!("fn main() {{\n{}\n}}\n", prints.join("\n"));
            for o2 in [false, true] {
                let exe = compile_tmp(&format!("generated_{seed}"), &source, o2);
                let out = Command::new(&exe).output().expect("the program starts");
                let stdout = String::from_utf8_lossy(&out.stdout);
                let lines: Vec<&str> = stdout.lines().collect();
                let first_wrong = exprs
                    .iter()
                    .enumerate()
                    .find(|(i, (_, value))| lines.get(*i) != Some(&value.to_string().as_str()));
                if let Some((i, (src, value))) = first_wrong {
                    panic!(
                        "seed {seed}, {} build, expression {i}: `{src}` printed {:?}, Rust \
                         says {value}; exit {:?}, stderr:\n{}",
                        if o2 { "-O2" } else { "O0" },
                        lines.get(i),
                        out.status,
                        String::from_utf8_lossy(&out.stderr)
                    );
                }
                assert_eq!(lines.len(), exprs.len(), "seed {seed}: extra output");
                assert_eq!(out.status.code(), Some(0), "seed {seed}: {:?}", out.status);
            }
        }
    }
}

/// GIVEN the stderr of a build whose source quotes `warning[W0012]` in a string, under a W0002
/// AND the stderr of a build with a real W0012
/// WHEN the run harness looks for an unused-name warning in each
/// THEN it finds none in the first and one in the second
#[test]
fn unused_warning_should_match_only_a_diagnostic_first_line() {
    let quoted = "warning[W0002]: `n` is never reassigned\n --> fib.sisu:6:13\n  |\n6 |     let mut n = 30; let _ = \"warning[W0012]\"\n  |             ^\n  |\nhelp: declare it with `let`\n  |\n6 -     let mut n = 30; let _ = \"warning[W0012]\"\n6 +     let n = 30; let _ = \"warning[W0012]\"\n  |\n\nsisu: 1 warning\nsisu: for more on a code, run `sisu explain <code>`: W0002\n";
    let real = "warning[W0012]: function `probe` is never called\n --> fib.sisu:4:4\n  |\n4 | fn probe() {}\n  |    ^^^^^ never called\n  |\n\nsisu: 1 warning\nsisu: for more on a code, run `sisu explain <code>`: W0012\n";
    assert!(!support::has_unused_warning(quoted));
    assert!(support::has_unused_warning(real));
}

/// GIVEN case sources with no marker, one valid marker, an indented marker, a repeated marker,
/// trailing text or another code
/// WHEN the run harness parses `// allow-warning:` lines
/// THEN only one start-of-line `// allow-warning: W0002` returns `Ok(true)`, an indented line is
/// ignored, and repeated, trailing or other forms fail
#[test]
fn allow_w0002_should_validate_start_of_line_markers() {
    let path = Path::new("case.sisu");
    assert_eq!(
        support::allow_w0002(path, "fn main() {}\n"),
        Ok(false),
        "no marker"
    );
    assert_eq!(
        support::allow_w0002(path, "// allow-warning: W0002\nfn main() {}\n"),
        Ok(true),
        "single valid marker"
    );
    assert_eq!(
        support::allow_w0002(path, "fn main() {\n    // allow-warning: W0002\n}\n"),
        Ok(false),
        "indented marker is ignored"
    );
    let err = support::allow_w0002(path, "// allow-warning: W0002\n// allow-warning: W0002\n")
        .expect_err("repeated marker should fail");
    assert!(err.contains("more than one"), "{err}");

    let err = support::allow_w0002(path, "// allow-warning: W0001\n")
        .expect_err("other code should fail");
    assert!(err.contains("must be `// allow-warning: W0002`"), "{err}");

    let err = support::allow_w0002(path, "// allow-warning: W0002 on purpose\n")
        .expect_err("trailing text should fail");
    assert!(err.contains("must be `// allow-warning: W0002`"), "{err}");
}

/// GIVEN build stderrs with zero, one or two W0002 warnings, or a quoted W0002
/// WHEN the run harness checks the build warnings with and without `allows_w0002`
/// THEN unmarked W0002, stale markers and two W0002 warnings fail, while clean builds, quoted
/// text and one marked W0002 pass
#[test]
fn check_build_warnings_should_accept_only_a_marked_single_w0002() {
    let path = Path::new("case.sisu");
    let one_w0002 = "warning[W0002]: `n` is never reassigned\n --> case.sisu:2:13\n";
    let two_w0002 =
        format!("{one_w0002}warning[W0002]: `m` is never reassigned\n --> case.sisu:3:13\n");
    let quoted_w0002 = "warning[W0004]: unused value\n2 |     let _ = \"warning[W0002]\"\n";

    assert_eq!(
        support::check_build_warnings(path, false, ""),
        Ok(()),
        "clean build"
    );
    assert_eq!(
        support::check_build_warnings(path, false, quoted_w0002),
        Ok(()),
        "quoted W0002 in excerpt"
    );
    assert_eq!(
        support::check_build_warnings(path, true, one_w0002),
        Ok(()),
        "marked single W0002"
    );

    let err = support::check_build_warnings(path, false, one_w0002)
        .expect_err("unmarked W0002 should fail");
    assert!(err.contains("unused `mut`"), "{err}");

    let err = support::check_build_warnings(path, true, "")
        .expect_err("stale allow-warning marker should fail");
    assert!(err.contains("stale"), "{err}");

    let err = support::check_build_warnings(path, true, &two_w0002)
        .expect_err("two W0002 warnings with one marker should fail");
    assert!(err.contains("reported 2"), "{err}");
}

/// GIVEN a build stderr with a W0012 warning and `allows_w0002` set to true
/// WHEN the run harness checks the build warnings
/// THEN it still rejects the unused-name warning
#[test]
fn check_build_warnings_should_reject_unused_names_even_with_w0002_marker() {
    let path = Path::new("case.sisu");
    let w0012 = "warning[W0012]: function `f` is never called\n --> case.sisu:1:4\n";
    let err = support::check_build_warnings(path, true, w0012)
        .expect_err("W0012 should fail even when W0002 is allowed");
    assert!(err.contains("unused name"), "{err}");
}

/// GIVEN a `run` case fixture with an unwritten `let mut` and no `// allow-warning: W0002` line
/// WHEN `support::run` builds and runs it
/// THEN it panics with the unmarked W0002 message
#[test]
fn run_harness_should_reject_an_unmarked_w0002_case() {
    let dir = fixture(
        "run_harness_should_reject_an_unmarked_w0002_case",
        &[
            (
                "a.sisu",
                "fn main() {\n    let mut n = 1\n    print(n)\n}\n",
            ),
            ("a.out", "1\n"),
        ],
    );
    let message = panic_message(|| support::run(&dir.join("a.sisu"), false));
    assert!(message.contains("unused `mut`"), "{message}");
}

/// The file of every token kind and every case of the lexer's rules.
const ALL_TOKENS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/tokens/all_tokens.sisu");

/// Compares the lexer in Sisu with `sisu build --emit tokens` on `input`, which goes into a file
/// of its own for the test `test`.
fn compare_text(test: &str, input: &str) {
    let dir = fixture(test, &[("input.sisu", input)]);
    let input = dir.join("input.sisu");
    selfhost::compare(&input, &selfhost::tokens_of(&input));
}

/// GIVEN `all_tokens.sisu` with each `\n` made `\r\n`
/// WHEN each build of the lexer reads it
/// THEN the tokens are those of `sisu build --emit tokens`, and each `Newline` sits on its `\r`
#[test]
fn selfhost_lexer_should_match_emit_tokens_on_all_tokens_with_carriage_returns() {
    let text = fs::read_to_string(ALL_TOKENS).expect("all_tokens.sisu should be readable");
    compare_text(
        "selfhost_lexer_should_match_emit_tokens_on_all_tokens_with_carriage_returns",
        &text.replace('\n', "\r\n"),
    );
}

/// GIVEN `all_tokens.sisu` without its final line break
/// WHEN each build of the lexer reads it
/// THEN the tokens are those of `sisu build --emit tokens`, and the last `Newline` follows the `}`
#[test]
fn selfhost_lexer_should_match_emit_tokens_on_all_tokens_without_a_final_line_break() {
    let text = fs::read_to_string(ALL_TOKENS).expect("all_tokens.sisu should be readable");
    compare_text(
        "selfhost_lexer_should_match_emit_tokens_on_all_tokens_without_a_final_line_break",
        text.strip_suffix('\n')
            .expect("all_tokens.sisu should end with a line break"),
    );
}

/// GIVEN the input `x\r`, a `\r` that ends the input
/// WHEN each build of the lexer reads it
/// THEN the `Newline` is at 1:3, after the `\r`, as in `sisu build --emit tokens`
#[test]
fn selfhost_lexer_should_match_emit_tokens_on_a_carriage_return_at_the_end() {
    compare_text(
        "selfhost_lexer_should_match_emit_tokens_on_a_carriage_return_at_the_end",
        "x\r",
    );
}

/// GIVEN the input `x\r\n`, a `\r` before a line feed
/// WHEN each build of the lexer reads it
/// THEN the `Newline` is at 1:2, on the `\r`, as in `sisu build --emit tokens`
#[test]
fn selfhost_lexer_should_match_emit_tokens_on_a_carriage_return_and_a_line_feed() {
    compare_text(
        "selfhost_lexer_should_match_emit_tokens_on_a_carriage_return_and_a_line_feed",
        "x\r\n",
    );
}

/// GIVEN the input `x\r\r\n`, two `\r` before a line feed
/// WHEN each build of the lexer reads it
/// THEN the `Newline` is at 1:3, on the second `\r`, as in `sisu build --emit tokens`
#[test]
fn selfhost_lexer_should_match_emit_tokens_on_two_carriage_returns_and_a_line_feed() {
    compare_text(
        "selfhost_lexer_should_match_emit_tokens_on_two_carriage_returns_and_a_line_feed",
        "x\r\r\n",
    );
}

/// GIVEN the input `a\rb\n`, a `\r` inside a line
/// WHEN each build of the lexer reads it
/// THEN `b` is at 1:3 and the `Newline` at 1:4, as in `sisu build --emit tokens`
#[test]
fn selfhost_lexer_should_match_emit_tokens_on_a_carriage_return_inside_a_line() {
    compare_text(
        "selfhost_lexer_should_match_emit_tokens_on_a_carriage_return_inside_a_line",
        "a\rb\n",
    );
}

/// GIVEN an empty input
/// WHEN each build of the lexer reads it
/// THEN it prints `1:1 Eof` only, as `sisu build --emit tokens` does
#[test]
fn selfhost_lexer_should_match_emit_tokens_on_an_empty_input() {
    compare_text(
        "selfhost_lexer_should_match_emit_tokens_on_an_empty_input",
        "",
    );
}

/// GIVEN an input of two comment lines and a blank line, no token
/// WHEN each build of the lexer reads it
/// THEN it prints `1:1 Eof` only, as `sisu build --emit tokens` does
#[test]
fn selfhost_lexer_should_match_emit_tokens_on_an_input_of_only_comments() {
    compare_text(
        "selfhost_lexer_should_match_emit_tokens_on_an_input_of_only_comments",
        "// one\n\n// two\n",
    );
}

/// GIVEN the input `x`, a comment line and a blank line, so a `Newline` stays pending to the end
/// WHEN each build of the lexer reads it
/// THEN the `Newline` is printed at 1:2, before the `Eof`, as in `sisu build --emit tokens`
#[test]
fn selfhost_lexer_should_match_emit_tokens_on_a_newline_pending_at_the_end() {
    compare_text(
        "selfhost_lexer_should_match_emit_tokens_on_a_newline_pending_at_the_end",
        "x\n// comment\n\n",
    );
}

/// GIVEN a `;` that is the first token of the input, with a name after it
/// WHEN each build of the lexer reads it
/// THEN the `;` prints nothing, as in `sisu build --emit tokens`
#[test]
fn selfhost_lexer_should_match_emit_tokens_on_a_semicolon_at_the_start() {
    compare_text(
        "selfhost_lexer_should_match_emit_tokens_on_a_semicolon_at_the_start",
        "; x\n",
    );
}

/// GIVEN multiline strings with CRLF, `\r\r\n`, EOF without a trailing newline,
/// a `;` immediately after closing `"""`, and interpolations
/// WHEN each build of the lexer reads them
/// THEN the tokens match `sisu build --emit tokens` byte for byte
#[test]
fn selfhost_lexer_should_match_emit_tokens_on_multiline_edge_cases() {
    let cases = [
        (
            "crlf",
            "fn main() {\r\n    let s = \"\"\"\r\n        a\r\n        b\r\n        \"\"\"\r\n}\r\n",
        ),
        (
            "cr_cr_lf",
            "fn main() {\r\r\n    let s = \"\"\"\r\n        a\r\r\n        \"\"\"\r\r\n}\r\r\n",
        ),
        ("eof_no_newline", "let s = \"\"\"\n    hi\n    \"\"\""),
        (
            "semi_after_close",
            "fn main() {\n    let s = \"\"\"\n    hi\n    \"\"\"; let x = 1\n}\n",
        ),
        (
            "interp",
            "fn main() {\n    let s = \"\"\"\n    {a} and {b:.2}\\\n    !\n    \"\"\"\n}\n",
        ),
        (
            "raw_and_hashes",
            "fn main() {\n    let a = r#\"\"\"#\n    let b = r#\"\"\"\n    keep \"\"\" here\n    \"\"\"#\n}\n",
        ),
    ];
    for (name, input) in cases {
        compare_text(
            &format!("selfhost_lexer_should_match_emit_tokens_on_multiline_edge_cases_{name}"),
            input,
        );
    }
}

/// GIVEN a program using all bitwise tokens, `&` and `|` in expressions, and nested generic `>>`
/// and `>>=` closings
/// WHEN each build of the lexer reads it
/// THEN the tokens match `sisu build --emit tokens` byte for byte
#[test]
fn selfhost_lexer_should_match_emit_tokens_on_bitwise_tokens_and_nested_generics() {
    let input = concat!(
        "fn main() {\n",
        "    let a = 1 & 2 | 3 ^ ~4 << 5 >> 1\n",
        "    let mut x = a\n",
        "    x &= 1\n",
        "    x |= 2\n",
        "    x ^= 3\n",
        "    x <<= 1\n",
        "    x >>= 1\n",
        "    let b: Box<Box<i64>> = Box(v: Box(v: 1))\n",
        "    let c: Box<Box<i64>>= Box(v: Box(v: 1))\n",
        "    let d: Box<Box<i64,>> = Box(v: Box(v: 1))\n",
        "    let e = 8 >>\n",
        "        1\n",
        "}\n",
        "struct FieldEnd {\n",
        "    b: Box<Box<i64>>\n",
        "    c: i64\n",
        "}\n",
        "fn g<T: I<Box<i64>>\n",
        ">>= J>(x: T) {}\n",
    );
    compare_text(
        "selfhost_lexer_should_match_emit_tokens_on_bitwise_tokens_and_nested_generics",
        input,
    );
}

/// GIVEN a `let` with the type `Box<i64>`, whose `>` ends the line, and a `let` after it
/// WHEN each build of the lexer reads it
/// THEN a `Newline` follows the `>`, as in `sisu build --emit tokens`
#[test]
fn selfhost_lexer_should_match_emit_tokens_on_a_greater_than_that_closes_a_type() {
    compare_text(
        "selfhost_lexer_should_match_emit_tokens_on_a_greater_than_that_closes_a_type",
        "fn f() {\n    let b: Box<i64>\n    let c = 1\n}\n",
    );
}

/// GIVEN a field of the type `i64??`, whose `??` ends the line, and a field after it
/// WHEN each build of the lexer reads it
/// THEN a `Newline` follows the `??`, as in `sisu build --emit tokens`
#[test]
fn selfhost_lexer_should_match_emit_tokens_on_a_question_question_that_closes_a_type() {
    compare_text(
        "selfhost_lexer_should_match_emit_tokens_on_a_question_question_that_closes_a_type",
        "struct C {\n    x: i64??\n    y: i64\n}\n",
    );
}

/// GIVEN a header whose bound list breaks after `&`
/// WHEN each build of the lexer reads it
/// THEN no `Newline` follows the `&` or the name before it, as in `sisu build --emit tokens`
#[test]
fn selfhost_lexer_should_match_emit_tokens_on_a_line_break_inside_a_bound_list() {
    compare_text(
        "selfhost_lexer_should_match_emit_tokens_on_a_line_break_inside_a_bound_list",
        "fn f<T: A &\n    B\n    & C>() {}\n",
    );
}

/// GIVEN a `}` and an `else` with a `;` between them on one line
/// WHEN each build of the lexer reads it
/// THEN the `;` prints nothing, as in `sisu build --emit tokens`
#[test]
fn selfhost_lexer_should_match_emit_tokens_on_a_semicolon_before_else() {
    compare_text(
        "selfhost_lexer_should_match_emit_tokens_on_a_semicolon_before_else",
        "fn f() {\n    if a {}; else {}\n}\n",
    );
}

/// GIVEN a `}` and an `else` on the next line
/// WHEN each build of the lexer reads it
/// THEN a `Newline` follows the `}`, as in `sisu build --emit tokens`
#[test]
fn selfhost_lexer_should_match_emit_tokens_on_an_else_at_the_start_of_a_line() {
    compare_text(
        "selfhost_lexer_should_match_emit_tokens_on_an_else_at_the_start_of_a_line",
        "fn f() {\n    if a {}\n    else {}\n}\n",
    );
}

/// GIVEN a line that ends with `_`, and a line after it
/// WHEN each build of the lexer reads it
/// THEN a `Newline` follows the `_`, as in `sisu build --emit tokens`
#[test]
fn selfhost_lexer_should_match_emit_tokens_on_an_underscore_at_the_end_of_a_line() {
    compare_text(
        "selfhost_lexer_should_match_emit_tokens_on_an_underscore_at_the_end_of_a_line",
        "fn f() {\n    _\n    x\n}\n",
    );
}

/// GIVEN a line that ends with `Self`, and a line after it
/// WHEN each build of the lexer reads it
/// THEN a `Newline` follows the `Self`, as in `sisu build --emit tokens`
#[test]
fn selfhost_lexer_should_match_emit_tokens_on_self_at_the_end_of_a_line() {
    compare_text(
        "selfhost_lexer_should_match_emit_tokens_on_self_at_the_end_of_a_line",
        "fn f() {\n    Self\n    x\n}\n",
    );
}

/// GIVEN a line that ends with `?`, and a line after it
/// WHEN each build of the lexer reads it
/// THEN a `Newline` follows the `?`, as in `sisu build --emit tokens`
#[test]
fn selfhost_lexer_should_match_emit_tokens_on_a_question_mark_at_the_end_of_a_line() {
    compare_text(
        "selfhost_lexer_should_match_emit_tokens_on_a_question_mark_at_the_end_of_a_line",
        "fn f() {\n    x?\n    y\n}\n",
    );
}

/// GIVEN `fn ->@inline` followed by `->` on the next line
/// WHEN each build of the lexer reads it
/// THEN a `Newline` follows `@inline`, as in `sisu build --emit tokens`
#[test]
fn selfhost_lexer_should_match_emit_tokens_on_arrow_after_attribute_line() {
    compare_text(
        "selfhost_lexer_should_match_emit_tokens_on_arrow_after_attribute_line",
        "fn ->@inline\n->\n",
    );
}

/// The source of a program that prints `word` and nothing else.
fn printing(word: &str) -> String {
    format!("fn main() {{\n    print(\"{word}\")\n}}\n")
}

/// The standard output of `exe` on an empty input, which must exit 0.
fn output_of(exe: &Path) -> String {
    let out = support::Invocation::default().run(exe, false);
    assert_eq!(out.status.code(), Some(0), "{}", exe.display());
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// GIVEN a scratch copy of a program and an empty scratch cache
/// WHEN the build runs twice in the cache
/// THEN the second call returns the same paths and leaves each executable's modification time
/// unchanged
#[test]
fn selfhost_build_should_reuse_its_cache() {
    let name = "selfhost_build_should_reuse_its_cache";
    let dir = fixture(name, &[("lexer.sisu", &printing("first"))]);
    let (source, cache) = (dir.join("lexer.sisu"), dir.join("cache"));
    let modified = |builds: &selfhost::Builds| {
        [&builds.o0, &builds.o2, &builds.rc_checks].map(|exe| {
            fs::metadata(exe)
                .and_then(|metadata| metadata.modified())
                .expect("a build should have a modification time")
        })
    };
    let first = selfhost::build(&source, &cache);
    let times = modified(&first);
    let second = selfhost::build(&source, &cache);
    assert_eq!(first, second);
    assert_eq!(times, modified(&second), "the second call built again");
}

/// GIVEN a scratch copy of a program that prints `first`, built into an empty scratch cache
/// WHEN the copy changes to print `second` and the build runs again in the cache
/// THEN the new build prints `second`
#[test]
fn selfhost_build_should_rebuild_when_its_source_changes() {
    let name = "selfhost_build_should_rebuild_when_its_source_changes";
    let dir = fixture(name, &[("lexer.sisu", &printing("first"))]);
    let (source, cache) = (dir.join("lexer.sisu"), dir.join("cache"));
    assert_eq!(output_of(&selfhost::build(&source, &cache).o2), "first\n");
    fs::write(&source, printing("second")).expect("the scratch source should be writable");
    assert_eq!(output_of(&selfhost::build(&source, &cache).o2), "second\n");
}

/// GIVEN a scratch copy of a program that prints `first`, built into a scratch cache
/// AND the copy changed to print `second` and to give a warning, so the next build stops half way
/// WHEN the copy goes back to print `first` and the build runs again in the cache
/// THEN the new build prints `first`, as the old stamp does not hide the half-made builds
#[test]
fn selfhost_build_should_rebuild_after_a_build_stops_half_way() {
    let name = "selfhost_build_should_rebuild_after_a_build_stops_half_way";
    let dir = fixture(name, &[("lexer.sisu", &printing("first"))]);
    let (source, cache) = (dir.join("lexer.sisu"), dir.join("cache"));
    selfhost::build(&source, &cache);
    let unused = format!("fn unused() {{}}\n{}", printing("second"));
    fs::write(&source, unused).expect("the scratch source should be writable");
    let stopped = panic::catch_unwind(AssertUnwindSafe(|| selfhost::build(&source, &cache)));
    assert!(stopped.is_err(), "a build with a warning should stop");
    fs::write(&source, printing("first")).expect("the scratch source should be writable");
    assert_eq!(output_of(&selfhost::build(&source, &cache).o0), "first\n");
}

/// GIVEN a file from each of `tests/run`, `tests/run-fail`, `tests/diagnostics`, `tests/programs`
/// and `tests/tokens`, and `selfhost/lexer.sisu`, `prelude.sisu` and `lang.sisu`, which lex
/// without an error
/// AND a file of `tests/diagnostics` that has a lexer error
/// WHEN the corpus check runs on each
/// THEN the lexer builds print the tokens of `sisu` for each of the first eight, and the last is
/// excluded
///
/// The datatest cases of `cases.rs` pass when a file is excluded, and when the check compares
/// nothing; this test names the files, so a check that compares no build, a classifier that
/// excludes every file, or one that compares a file `sisu` rejects, fails here.
#[test]
fn selfhost_corpus_should_compare_a_file_from_each_directory() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let compared = [
        "tests/run/fib.sisu",
        "tests/run-fail/div_zero.sisu",
        "tests/diagnostics/assign_function.sisu",
        "tests/programs/deepchain.sisu",
        "tests/tokens/all_tokens.sisu",
        "../../selfhost/lexer.sisu",
        "src/prelude.sisu",
        "src/lang.sisu",
    ];
    for file in compared {
        let builds = selfhost::check(&root.join(file));
        assert!(
            builds.is_some_and(|builds| builds > 0),
            "{file}: no build of the lexer was compared"
        );
    }
    assert_eq!(
        selfhost::check(&root.join("tests/diagnostics/E0003.sisu")),
        None
    );
}

/// The lexer's own source, the largest program that the lexer reads here.
const LEXER_SOURCE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../selfhost/lexer.sisu");

/// GIVEN `all_tokens.sisu` as input
/// WHEN the plain build of the lexer reads it under Valgrind
/// THEN the run exits 0, so it leaks nothing and makes no memory error, and prints the tokens
/// that `sisu build --emit tokens` prints
#[test]
fn selfhost_valgrind_o0_should_match_emit_tokens_on_all_tokens() {
    selfhost::compare_under_valgrind(&selfhost::builds().o0, Path::new(ALL_TOKENS));
}

/// GIVEN `all_tokens.sisu` as input
/// WHEN the `-O2` build of the lexer reads it under Valgrind
/// THEN the run exits 0, so it leaks nothing and makes no memory error, and prints the tokens
/// that `sisu build --emit tokens` prints
#[test]
fn selfhost_valgrind_o2_should_match_emit_tokens_on_all_tokens() {
    selfhost::compare_under_valgrind(&selfhost::builds().o2, Path::new(ALL_TOKENS));
}

/// GIVEN `selfhost/lexer.sisu` as input
/// WHEN the plain build of the lexer reads it under Valgrind
/// THEN the run exits 0, so it leaks nothing and makes no memory error, and prints the tokens
/// that `sisu build --emit tokens` prints
#[test]
fn selfhost_valgrind_o0_should_match_emit_tokens_on_the_lexer() {
    selfhost::compare_under_valgrind(&selfhost::builds().o0, Path::new(LEXER_SOURCE));
}

/// GIVEN `selfhost/lexer.sisu` as input
/// WHEN the `-O2` build of the lexer reads it under Valgrind
/// THEN the run exits 0, so it leaks nothing and makes no memory error, and prints the tokens
/// that `sisu build --emit tokens` prints
#[test]
fn selfhost_valgrind_o2_should_match_emit_tokens_on_the_lexer() {
    selfhost::compare_under_valgrind(&selfhost::builds().o2, Path::new(LEXER_SOURCE));
}

/// Builds `source` into a temporary executable and runs it, returning its `Output`.
fn build_and_run(name: &str, source: &str) -> Output {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    fs::write(dir.join(format!("{name}.sisu")), source).expect("writes test source");
    let exe = compile_to_tmp(dir, name, false, &[]);
    Command::new(exe).output().expect("runs test executable")
}

/// GIVEN programs with failing 2-operand comparison assertions whose operands print `"eval"`
/// WHEN each program builds and runs
/// THEN each exits 101, prints `"eval"` twice on stdout, and prints the expected lines on stderr
#[test]
fn assert_compare_should_print_quoted_values_and_eval_once() {
    let helper = "\
fn next(v: i64) -> i64 {
    print(\"eval\")
    v
}
fn next_s(v: string) -> string {
    print(\"eval\")
    v
}
fn next_c(v: char) -> char {
    print(\"eval\")
    v
}
";
    let rows: &[(&str, &str, &[&str])] = &[
        (
            "eq",
            "assert(next(1) == next(2))",
            &[
                "assertion failed: next(1) == next(2)",
                "  left:  1",
                "  right: 2",
            ],
        ),
        (
            "ne",
            "assert(next(5) != next(5))",
            &["  left:  5", "  right: 5"],
        ),
        (
            "lt",
            "assert(next(9) < next(3))",
            &["  left:  9", "  right: 3"],
        ),
        (
            "le",
            "assert(next(9) <= next(3))",
            &["  left:  9", "  right: 3"],
        ),
        (
            "gt",
            "assert(next(1) > next(4))",
            &["  left:  1", "  right: 4"],
        ),
        (
            "ge",
            "assert(next(1) >= next(4))",
            &["  left:  1", "  right: 4"],
        ),
        (
            "string_quoted",
            "assert(next_s(\"hi\") == next_s(\"hi \"))",
            &["  left:  \"hi\"", "  right: \"hi \""],
        ),
        (
            "string_non_ascii",
            "assert(next_s(\"café\") == next_s(\"café \"))",
            &[
                "assertion failed: next_s(\"café\") == next_s(\"café \")",
                "  left:  \"café\"",
                "  right: \"café \"",
            ],
        ),
        (
            "char_quoted",
            "assert(next_c('a') == next_c('b'))",
            &["  left:  'a'", "  right: 'b'"],
        ),
        (
            "with_message",
            "assert(next(1) == next(2), \"must match\")",
            &[
                "assertion failed: must match (next(1) == next(2))",
                "  left:  1",
                "  right: 2",
            ],
        ),
    ];
    for &(row, stmt, expected_lines) in rows {
        let src = format!("{helper}fn main() {{\n    {stmt}\n}}\n");
        let out = build_and_run(&format!("assert_cmp_{row}"), &src);
        assert_eq!(out.status.code(), Some(101), "row `{row}` should exit 101");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert_eq!(stdout, "eval\neval\n", "row `{row}` stdout");
        let stderr = String::from_utf8_lossy(&out.stderr);
        for line in expected_lines {
            assert!(
                stderr.contains(line),
                "row `{row}` stderr missing {line:?}:\n{stderr}"
            );
        }
    }
}

/// GIVEN programs comparing structs, generic types, `None` on `any`, multi-line conditions, and
/// spaced strings
/// WHEN each program builds and runs
/// THEN each exits 101 with the expected formatted comparison output on stderr
#[test]
fn assert_compare_should_compose_with_structs_generics_none_and_multiline() {
    let rows: &[(&str, &str, &[&str])] = &[
        (
            "struct_dbg",
            "struct Node: Eq {\n    x: i64\n    fn eq(self, other: Node) -> bool { self.x == other.x }\n}\nfn main() {\n    assert(Node(x: 1) == Node(x: 2))\n}\n",
            &["  left:  Node(x: 1)", "  right: Node(x: 2)"],
        ),
        (
            "generic_display",
            "struct Tag: Eq, Display {\n    id: i64\n    fn eq(self, other: Tag) -> bool { self.id == other.id }\n    fn to_string(self) -> string { \"tag#{self.id}\" }\n}\nfn chk<T: Eq>(a: T, b: T) {\n    assert(a == b)\n}\nfn main() {\n    chk(Tag(id: 1), Tag(id: 2))\n}\n",
            &["  left:  tag#1", "  right: tag#2"],
        ),
        (
            "none_presence",
            "interface Show {}\nstruct BoxVal: Show {}\nfn main() {\n    let o: (any Show)? = Some(BoxVal())\n    assert(o == None)\n}\n",
            &["  left:  BoxVal()", "  right: None"],
        ),
        (
            "multiline",
            "fn main() {\n    assert(1\n        == 2)\n}\n",
            &["assertion failed: 1 == 2", "  left:  1", "  right: 2"],
        ),
        (
            "string_spaces",
            "fn main() {\n    assert(\"a\" == \"a    \")\n}\n",
            &[
                "assertion failed: \"a\" == \"a    \"",
                "  left:  \"a\"",
                "  right: \"a    \"",
            ],
        ),
    ];
    for &(row, src, expected_lines) in rows {
        let out = build_and_run(&format!("assert_compose_{row}"), src);
        assert_eq!(out.status.code(), Some(101), "row `{row}` should exit 101");
        let stderr = String::from_utf8_lossy(&out.stderr);
        for line in expected_lines {
            assert!(
                stderr.contains(line),
                "row `{row}` stderr missing {line:?}:\n{stderr}"
            );
        }
    }
}

/// GIVEN programs with failing non-binary or move-only assertions
/// WHEN each program builds and runs
/// THEN each exits 101 with plain failure text and no `left:` or `right:` lines
#[test]
fn assert_bool_should_print_plain_failure_for_non_binary_conditions() {
    let rows: &[(&str, &str, &str)] = &[
        (
            "plain_false",
            "fn main() {\n    assert(false)\n}\n",
            "assertion failed: false",
        ),
        (
            "custom_msg",
            "fn main() {\n    assert(false, \"custom\")\n}\n",
            "assertion failed: custom",
        ),
        (
            "chain",
            "fn main() {\n    assert(1 < 5 < 3)\n}\n",
            "assertion failed: 1 < 5 < 3",
        ),
        (
            "no_copy_none",
            "struct Handle: NoCopy { id: i64 }\nfn main() {\n    let o: Handle? = Some(Handle(id: 1))\n    assert(o == None)\n}\n",
            "assertion failed: o == None",
        ),
        (
            "no_copy_eq",
            "struct Handle: NoCopy, Eq {\n    id: i64\n    fn eq(self, other: Handle) -> bool { self.id == other.id }\n}\nfn main() {\n    let a = Handle(id: 1)\n    let b = Handle(id: 2)\n    assert(a == b)\n}\n",
            "assertion failed: a == b",
        ),
    ];
    for &(row, src, expected) in rows {
        let out = build_and_run(&format!("assert_bool_{row}"), src);
        assert_eq!(out.status.code(), Some(101), "row `{row}` should exit 101");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(expected),
            "row `{row}` stderr missing {expected:?}:\n{stderr}"
        );
        assert!(
            !stderr.contains("  left:") && !stderr.contains("  right:"),
            "row `{row}` stderr should not contain left/right:\n{stderr}"
        );
    }
}

/// GIVEN failing assertions calling written consuming `Eq` and `Ord` methods on counted types
/// WHEN each program builds with `ASan` and runs with `detect_leaks=0`
/// THEN each exits 101 with the comparison output and zero `AddressSanitizer` reports
#[cfg(target_os = "linux")]
#[test]
fn failing_assert_with_consuming_eq_and_ord_should_pass_asan() {
    let src = "\
struct Boxed: Eq, Ord {
    tag: string
    fn eq(self, other: Boxed) -> bool {
        let pair = [self, other]
        pair[0].tag == pair[1].tag
    }
    fn less(self, other: Boxed) -> bool {
        let pair = [self, other]
        pair[0].tag < pair[1].tag
    }
}
";
    for (row, call, left, right) in [
        (
            "eq",
            "assert(a == b)",
            "  left:  Boxed(tag: \"left\")",
            "  right: Boxed(tag: \"right\")",
        ),
        (
            "lt",
            "assert(b < a)",
            "  left:  Boxed(tag: \"right\")",
            "  right: Boxed(tag: \"left\")",
        ),
    ] {
        let program = format!(
            "{src}fn main() {{\n    let a = Boxed(tag: \"left\")\n    let b = Boxed(tag: \"right\")\n    {call}\n}}\n"
        );
        let exe = sanitized_exe(&format!("assert_consuming_{row}"), &program, &[]);
        let out = sanitized_command(exe)
            .env(
                "ASAN_OPTIONS",
                format!("{}:detect_leaks=0", support::ASAN_OPTIONS),
            )
            .output()
            .expect("runs sanitized executable");
        assert_eq!(out.status.code(), Some(101), "row `{row}` should exit 101");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !stderr.contains("AddressSanitizer"),
            "row `{row}` hit ASan:\n{stderr}"
        );
        assert!(stderr.contains(left), "row `{row}` stderr:\n{stderr}");
        assert!(stderr.contains(right), "row `{row}` stderr:\n{stderr}");
    }
}

/// Whether `source` contains a `mut` argument on a field or element (`mut <ident>[.\[]`).
fn has_mut_place_arg(source: &str) -> bool {
    let bytes = source.as_bytes();
    let mut i = 0;
    while i + 4 < bytes.len() {
        if &bytes[i..i + 4] == b"mut " {
            let mut j = i + 4;
            if j < bytes.len() && (bytes[j].is_ascii_lowercase() || bytes[j] == b'_') {
                j += 1;
                while j < bytes.len()
                    && (bytes[j].is_ascii_lowercase()
                        || bytes[j].is_ascii_digit()
                        || bytes[j] == b'_')
                {
                    j += 1;
                }
                if j < bytes.len() && matches!(bytes[j], b'.' | b'[') {
                    return true;
                }
            }
        }
        i += 1;
    }
    false
}

/// GIVEN a recursive tree struct that inserts through `self.left?.insert(k)`
/// WHEN `main` inserts 0, 100, and 400 keys at `-O0` and `-O2`
/// THEN each run allocates once for each inserted key
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "reads Valgrind's output, and Valgrind runs only on Linux"
)]
fn safe_chain_tree_insert_should_allocate_once_per_key() {
    let dir = empty_dir("safe_chain_tree_insert");
    let exe_o0 = dir.join("tree_o0");
    let exe_o2 = dir.join("tree_o2");
    for (exe, flags) in [
        (&exe_o0, &["--allocator", "system"][..]),
        (&exe_o2, &["-O2", "--allocator", "system"][..]),
    ] {
        let build = support::sisu(
            Path::new(RUN),
            "safe_chain_tree_insert_allocations.sisu",
            exe,
            flags,
        )
        .output()
        .expect("sisu should start");
        assert_eq!(
            build.status.code(),
            Some(0),
            "build failed ({flags:?}): {}",
            String::from_utf8_lossy(&build.stderr)
        );
        let (out0, a0) = heap_allocs(exe, b"000\n");
        let (out100, a100) = heap_allocs(exe, b"100\n");
        let (out400, a400) = heap_allocs(exe, b"400\n");
        assert_eq!(out0, "0\n", "flags: {flags:?}");
        assert_eq!(out100, "100\n", "flags: {flags:?}");
        assert_eq!(out400, "400\n", "flags: {flags:?}");
        // The root `Tree?` local sits inline on the stack; each child node allocates one box.
        assert_eq!(
            a100 - a0,
            99,
            "100 keys should allocate 99 child boxes ({flags:?})"
        );
        assert_eq!(
            a400 - a0,
            399,
            "400 keys should allocate 399 child boxes ({flags:?})"
        );
    }
}

/// GIVEN every `tests/run` program with a `mut` field or element argument, and every `mut_take_*`
/// allocation program
/// WHEN each program is built with the take and with `--no-take`
/// THEN both builds print the same bytes and exit with the same code
#[test]
fn no_take_switch_should_change_no_output() {
    let mut cases: Vec<PathBuf> = fs::read_dir(RUN)
        .expect("reads tests/run")
        .filter_map(|entry| {
            let path = entry.expect("dir entry").path();
            if path.extension().and_then(|e| e.to_str()) != Some("sisu") {
                return None;
            }
            let stem = path.file_stem()?.to_str()?;
            let source = fs::read_to_string(&path).expect("reads fixture");
            (stem.starts_with("mut_take_")
                || stem.starts_with("chain_call_")
                || stem.starts_with("safe_chain_")
                || has_mut_place_arg(&source))
            .then_some(path)
        })
        .collect();
    cases.sort();
    assert!(!cases.is_empty(), "should find at least one mut place case");
    let out_dir = empty_dir("no_take_switch");
    let workers = thread::available_parallelism()
        .map_or(4, std::num::NonZeroUsize::get)
        .min(cases.len());
    let next = std::sync::atomic::AtomicUsize::new(0);
    let failures = std::sync::Mutex::new(Vec::<String>::new());
    thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                while let Some(path) = {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    cases.get(i)
                } {
                    let stem = path.file_stem().expect("file stem").to_string_lossy();
                    let name = path.file_name().expect("file name").to_string_lossy();
                    let dir = path.parent().expect("parent dir");
                    let with_take = out_dir.join(format!("{stem}_take"));
                    let no_take = out_dir.join(format!("{stem}_no_take"));
                    let run_one = |exe: &Path, flags: &[&str]| {
                        let build = support::sisu(dir, &name, exe, flags)
                            .output()
                            .expect("sisu starts");
                        assert_eq!(
                            build.status.code(),
                            Some(0),
                            "build {stem} {flags:?}: {}",
                            String::from_utf8_lossy(&build.stderr)
                        );
                        Command::new(exe)
                            .stdin(Stdio::null())
                            .output()
                            .expect("program runs")
                    };
                    let a = run_one(&with_take, &[]);
                    let b = run_one(&no_take, &["--no-take"]);
                    if a.status.code() != b.status.code() || a.stdout != b.stdout {
                        failures.lock().expect("lock").push(format!(
                            "{stem}: take ({:?}) {:?} != no-take ({:?}) {:?}",
                            a.status.code(),
                            String::from_utf8_lossy(&a.stdout),
                            b.status.code(),
                            String::from_utf8_lossy(&b.stdout)
                        ));
                    }
                }
            });
        }
    });
    let failures = failures.into_inner().expect("lock");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// GIVEN loops overwriting unique `s._p = Some(new_b)` and unique `s.p = new_b`
/// WHEN both loops run under the allocation-counting harness at -O0 and -O2
/// THEN both loops perform zero extra box allocations per iteration
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "reads Valgrind's output, and Valgrind runs only on Linux"
)]
fn whole_field_boxed_struct_overwrite_should_reuse_unique_box() {
    let src = "struct A {\n    p: B\n    _p: B?\n}\n\
               struct B {\n    _a: A?\n    n: i64\n}\n\
               fn main() {\n\
                   let mode = read_line() ?? \"\"\n\
                   let mut s = A(p: B(_a: None, n: 0), _p: Some(B(_a: None, n: 0)))\n\
                   if mode == \"opt\" {\n\
                       for i in 0..1000 {\n\
                           s._p = Some(B(_a: None, n: i))\n\
                       }\n\
                       print(s._p?.n ?? -1)\n\
                   } else if mode == \"plain\" {\n\
                       for i in 0..1000 {\n\
                           s.p = B(_a: None, n: i)\n\
                       }\n\
                       print(s.p.n)\n\
                   } else {\n\
                       print(s.p.n)\n\
                   }\n\
               }\n";
    for o2 in [false, true] {
        let exe = compile_tmp_for_valgrind("boxed_overwrite_k", src, o2);
        let (no_out, no_allocs) = heap_allocs(&exe, b"no\n");
        let (opt_out, opt_allocs) = heap_allocs(&exe, b"opt\n");
        let (plain_out, plain_allocs) = heap_allocs(&exe, b"plain\n");
        assert_eq!(no_out, "0\n");
        assert_eq!(opt_out, "999\n");
        assert_eq!(plain_out, "999\n");
        let base = i64::try_from(no_allocs).expect("count fits i64");
        assert_eq!(
            i64::try_from(opt_allocs).expect("count fits i64") - base,
            0,
            "s._p = Some(new_b) should allocate 0 boxes per iteration (o2={o2})"
        );
        assert_eq!(
            i64::try_from(plain_allocs).expect("count fits i64") - base,
            0,
            "s.p = new_b should allocate 0 boxes per iteration (o2={o2})"
        );
    }
}

const BOXED_OPTIONAL_AND_STRUCT_REWRITE_SRC: &str = "enum Chain {\n    End\n    Link(i64, Chain?)\n}\n\
               struct S {\n    e: E?\n    k: i64\n}\n\
               enum E {\n    A(s: S, t: i64)\n    B\n}\n\
               enum Expr {\n    Lit(i64)\n    Neg(Expr)\n    Wrap(Pair)\n}\n\
               struct Pair {\n    head: Expr\n    tail: Expr?\n}\n\
               @noinline\n\
               fn step_bind(c: Chain) -> Chain {\n\
                   match c {\n\
                       Link(n, next) => Chain.Link(n + 1, next)\n\
                       End => Chain.End\n\
                   }\n\
               }\n\
               @noinline\n\
               fn step_some(c: Chain) -> Chain {\n\
                   match c {\n\
                       Link(n, Some(next)) => Chain.Link(n + 1, Some(next))\n\
                       Link(n, None) => Chain.Link(n + 1, None)\n\
                       End => Chain.End\n\
                   }\n\
               }\n\
               @noinline\n\
               fn step_struct_in_enum(e: E) -> E {\n\
                   match e {\n\
                       E.A(s, t) => E.A(s: S(e: s.e, k: s.k + 1), t: t + 1)\n\
                       E.B => E.B\n\
                   }\n\
               }\n\
               @noinline\n\
               fn make_neg(n: i64) -> Expr {\n\
                   Expr.Neg(Expr.Lit(n))\n\
               }\n\
               @noinline\n\
               fn to_pair(e: Expr) -> Pair {\n\
                   match e {\n\
                       Expr.Neg(inner) => Pair(head: inner, tail: None)\n\
                       other => Pair(head: other, tail: None)\n\
                   }\n\
               }\n\
               @noinline\n\
               fn expr_value(e: Expr) -> i64 {\n\
                   match e {\n\
                       Expr.Neg(Expr.Lit(n)) => n\n\
                       Expr.Lit(n) => n\n\
                       Expr.Neg(_) => -1\n\
                       Expr.Wrap(_) => -2\n\
                   }\n\
               }\n\
               @noinline\n\
               fn pair_value(p: Pair) -> i64 {\n\
                   match p.head {\n\
                       Expr.Lit(n) => n\n\
                       _ => -1\n\
                   }\n\
               }\n\
               fn chain_head(c: Chain) -> i64 {\n\
                   match c {\n\
                       Link(n, _) => n\n\
                       End => -1\n\
                   }\n\
               }\n\
               fn e_value(e: E) -> i64 {\n\
                   match e {\n\
                       E.A(s, t) => s.k + t\n\
                       E.B => -1\n\
                   }\n\
               }\n\
               fn main() {\n\
                   let mode = read_line() ?? \"\"\n\
                   let iters = if mode == \"go\" { 1000 } else { 0 }\n\
                   let mut c1 = Chain.Link(0, Some(Chain.Link(1, None)))\n\
                   let mut c2 = Chain.Link(0, Some(Chain.Link(1, None)))\n\
                   let mut e = E.A(s: S(e: None, k: 0), t: 0)\n\
                   for _ in 0..iters {\n\
                       c1 = step_bind(c1)\n\
                       c2 = step_some(c2)\n\
                       e = step_struct_in_enum(e)\n\
                   }\n\
                   let mut acc = 0\n\
                   if mode == \"go\" {\n\
                       for i in 0..1000 {\n\
                           acc += pair_value(to_pair(make_neg(i)))\n\
                       }\n\
                   } else {\n\
                       for i in 0..1000 {\n\
                           acc += expr_value(make_neg(i))\n\
                       }\n\
                   }\n\
                   print(chain_head(c1) + chain_head(c2) + e_value(e) + acc)\n\
               }\n";

/// GIVEN unique boxed optional chains, an enum-held boxed struct, and a struct rewrite
/// WHEN each rewrite runs in a loop under the allocation-counting harness at -O0 and -O2
/// THEN each rewrite allocates zero extra boxes per iteration
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "reads Valgrind's output, and Valgrind runs only on Linux"
)]
fn boxed_optional_and_struct_rewrites_should_allocate_zero_boxes_when_unique() {
    for o2 in [false, true] {
        let exe = compile_tmp_for_valgrind(
            "boxed_opt_struct_reuse",
            BOXED_OPTIONAL_AND_STRUCT_REWRITE_SRC,
            o2,
        );
        let (base_out, base_allocs) = heap_allocs(&exe, b"no\n");
        let (go_out, go_allocs) = heap_allocs(&exe, b"go\n");
        assert_eq!(base_out, "499500\n");
        assert_eq!(go_out, "503500\n");
        assert_eq!(
            i64::try_from(go_allocs).expect("count fits i64")
                - i64::try_from(base_allocs).expect("count fits i64"),
            0,
            "unique boxed optional and struct rewrites should allocate 0 extra boxes (o2={o2})"
        );
    }
}

/// GIVEN a program that builds a 100,000-node chain and prints it, built with
///   `--allocator system`
/// WHEN it runs under a 256 KiB main stack and a 20,000 KiB virtual address-space limit
/// THEN it aborts with signal 6 and reports the failed stack-segment allocation on stderr
#[cfg(target_os = "linux")]
#[test]
fn stack_grow_oom_should_report_allocation_failure_under_address_space_limit() {
    let source = "\
struct Node {
    v: i64
    kids: [Node]
}
fn main(args: [string]) {
    let mut n = 1
    for _ in 1..args.len() { n *= 10 }
    let mut a = Node(v: 1, kids: [])
    for i in 0..n { a = Node(v: i, kids: [a]) }
    print(a)
}
";
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let name = "stack_grow_oom_system";
    fs::write(dir.join(format!("{name}.sisu")), source).expect("source should write");
    let exe = dir.join(name);
    support::compile(dir, name, &exe, &["-O2", "--allocator", "system"]);

    // Cap the main stack at 256 KiB so `sisu_stack_grow`'s `mmap` hits `RLIMIT_AS` before
    // kernel main-stack auto-growth can fail with SIGSEGV.
    let out = Command::new("sh")
        .args([
            "-c",
            r#"ulimit -c 0 && ulimit -s 256 && ulimit -v 20000 && exec "$0" a a a a a a"#,
        ])
        .arg(&exe)
        .output()
        .expect("sh should start");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.stdout.is_empty(),
        "printing should start before stack segment mmap fails"
    );
    assert_eq!(out.status.signal(), Some(6), "status: {:?}", out.status);
    assert!(
        stderr.contains("memory allocation of ") && stderr.contains(" bytes failed"),
        "stderr should report stack allocation failure, got: {stderr:?}"
    );
}

/// GIVEN a loop running `report += "...{step(i)?}..."` over 10,000 items
/// WHEN built with `-O2 --emit ir`
/// THEN the IR after `-O2` appends to `report` in place with `@sisu_rc.concat.string` and makes
/// no copy of `report` on the success path
#[test]
fn question_in_an_append_should_append_in_place() {
    let source = "\
@noinline
fn step(i: i64) -> i64 | string {
    if i < 0 {
        fail \"neg\"
    }
    i
}

fn build_report(n: i64) -> string | string {
    let mut report = \"\"
    for i in 0..n {
        report += \":{step(i)?}:\"
    }
    report
}

fn main() {
    match build_report(10000) {
        Ok(r) => print(r.len())
        Err(e) => eprint(e)
    }
}
";
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    fs::write(dir.join("question_append.sisu"), source).expect("writes");
    let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .current_dir(dir)
        .args(["build", "-O2", "--emit", "ir", "question_append.sisu"])
        .output()
        .expect("sisu starts");
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let ir = String::from_utf8_lossy(&out.stdout);
    let (_, after) = ir
        .split_once("\n; after default<O2>\n")
        .expect("the IR should have a `; after default<O2>` line");
    assert!(
        after.contains("@sisu_rc.concat.string"),
        "expected in-place string append `@sisu_rc.concat.string` in IR after -O2"
    );
    assert!(
        !after.contains("@sisu_rc.retain.string"),
        "expected no retain/copy of `report` on the in-place append path in IR after -O2"
    );
}

/// GIVEN a failing `main` that prints `a` to stdout, then fails with an error whose `to_string`
/// prints `b` and builds its text at run time
/// WHEN stdout and stderr are redirected into one pipe
/// THEN the combined stream holds `a\nb\nerror: built at 3\n` in exact write order and exits 1
#[test]
#[cfg(unix)]
fn failing_main_should_write_in_order() {
    let source = include_str!("run/main_fails.sisu");
    let exe = compile_tmp("failing_main_order", source, false);
    let exe_str = exe.to_str().expect("temp executable path should be UTF-8");
    let out = Command::new("sh")
        .args(["-c", r#""$1" 2>&1"#, "_", exe_str])
        .stdin(Stdio::null())
        .output()
        .expect("sh starts");
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "a\nb\nerror: built at 3\n"
    );
}

/// GIVEN a run case marked `// exit: 1` whose `main` exits 0
/// WHEN `support::run` checks it
/// THEN it panics because the exit code does not match the marker
#[test]
fn exit_marker_should_fail_on_a_wrong_code() {
    let dir = fixture(
        "exit_marker_wrong_code",
        &[
            ("a.sisu", "// exit: 1\nfn main() {\n    print(1)\n}\n"),
            ("a.out", "1\n"),
        ],
    );
    let message = panic_message(|| support::run(&dir.join("a.sisu"), false));
    assert!(
        message.contains("exit") || message.contains("Some(0)") || message.contains("Some(1)"),
        "{message}"
    );
}

/// GIVEN a small C program with a real heap use-after-free
/// WHEN it runs through `Invocation::run_asan` and `Invocation::run_under` (Valgrind)
/// THEN both exit 99, never 1, so a sanitizer or Valgrind error cannot pass as `// exit: 1`
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "ASan and Valgrind run on Linux")]
fn sanitizer_error_should_not_pass_as_exit_1() {
    let c_src = "\
#include <stdlib.h>
int main(void) {
    char *p = (char *)malloc(16);
    if (!p) return 2;
    p[0] = 'x';
    free(p);
    return p[0] == 'x' ? 0 : 3;
}
";
    let dir = fixture("sanitizer_exit_99", &[("uaf.c", c_src)]);
    let asan_exe = dir.join("uaf-asan");
    let cc_asan = Command::new("cc")
        .args(["-O0", "-fsanitize=address", "uaf.c", "-o"])
        .arg(&asan_exe)
        .current_dir(&dir)
        .output()
        .expect("cc starts");
    assert!(
        cc_asan.status.success(),
        "cc -fsanitize=address failed: {}",
        String::from_utf8_lossy(&cc_asan.stderr)
    );
    let asan_out = support::Invocation::default().run_asan(&asan_exe);
    assert_eq!(
        asan_out.status.code(),
        Some(99),
        "ASan should exit 99, not {:?}:\n{}",
        asan_out.status.code(),
        String::from_utf8_lossy(&asan_out.stderr)
    );

    let vg_exe = dir.join("uaf-vg");
    let cc_vg = Command::new("cc")
        .args(["-O0", "uaf.c", "-o"])
        .arg(&vg_exe)
        .current_dir(&dir)
        .output()
        .expect("cc starts");
    assert!(
        cc_vg.status.success(),
        "cc failed: {}",
        String::from_utf8_lossy(&cc_vg.stderr)
    );
    let vg_out = support::Invocation::default().run_under(&vg_exe, Path::new("valgrind"));
    assert_eq!(
        vg_out.status.code(),
        Some(99),
        "Valgrind should exit 99, not {:?}:\n{}",
        vg_out.status.code(),
        String::from_utf8_lossy(&vg_out.stderr)
    );
}

/// GIVEN a run case with `a.files/` and `a.expect/`
/// WHEN `support::run` checks matching files, a one-byte UTF-8 difference, a one-byte binary
/// difference, and a missing expected file
/// THEN matching files pass, and each mismatch or missing file panics and names its path
#[test]
fn expected_file_should_fail_on_one_byte_of_difference() {
    let dir = fixture(
        "expected_file_matches",
        &[
            ("a.sisu", "fn main() {\n    print(1)\n}\n"),
            ("a.out", "1\n"),
            ("a.files/out.txt", "hello\n"),
            ("a.files/d/keep.txt", "nested\n"),
            ("a.expect/out.txt", "hello\n"),
            ("a.expect/d/keep.txt", "nested\n"),
        ],
    );
    support::run(&dir.join("a.sisu"), false);

    let diff_dir = fixture(
        "expected_file_one_byte_diff",
        &[
            ("a.sisu", "fn main() {\n    print(1)\n}\n"),
            ("a.out", "1\n"),
            ("a.files/out.txt", "hello\n"),
            ("a.expect/out.txt", "hellp\n"),
        ],
    );
    let message = panic_message(|| support::run(&diff_dir.join("a.sisu"), false));
    assert!(message.contains("out.txt"), "{message}");
    assert!(message.contains("offset 4"), "{message}");

    let bin_dir = fixture(
        "expected_file_binary_diff",
        &[
            ("a.sisu", "fn main() {\n    print(1)\n}\n"),
            ("a.out", "1\n"),
        ],
    );
    fs::create_dir_all(bin_dir.join("a.files/d")).expect("creates files subdir");
    fs::create_dir_all(bin_dir.join("a.expect/d")).expect("creates expect subdir");
    fs::write(bin_dir.join("a.files/d/raw.bin"), [0xff, 0x00, 0xfe]).expect("writes actual");
    fs::write(bin_dir.join("a.expect/d/raw.bin"), [0xff, 0x01, 0xfe]).expect("writes expected");
    let message = panic_message(|| support::run(&bin_dir.join("a.sisu"), false));
    assert!(message.contains("d/raw.bin"), "{message}");
    assert!(message.contains("offset 1"), "{message}");

    let missing_dir = fixture(
        "expected_file_missing",
        &[
            ("a.sisu", "fn main() {\n    print(1)\n}\n"),
            ("a.out", "1\n"),
            ("a.expect/missing.txt", "data\n"),
        ],
    );
    let message = panic_message(|| support::run(&missing_dir.join("a.sisu"), false));
    assert!(message.contains("missing.txt"), "{message}");
}

/// GIVEN a run case with `// absent:` markers
/// WHEN `support::run` checks a missing file, a present file, and multiple markers
/// THEN missing files pass, and an existing file panics and names its path
#[test]
fn absent_marker_should_fail_when_the_file_exists() {
    let absent_dir = fixture(
        "absent_marker_missing",
        &[
            (
                "a.sisu",
                "// absent: missing.txt\nfn main() {\n    print(1)\n}\n",
            ),
            ("a.out", "1\n"),
        ],
    );
    support::run(&absent_dir.join("a.sisu"), false);

    let present_dir = fixture(
        "absent_marker_present",
        &[
            (
                "a.sisu",
                "// absent: missing.txt\n// absent: present.txt\nfn main() {\n    print(1)\n}\n",
            ),
            ("a.out", "1\n"),
            ("a.files/present.txt", "exists\n"),
        ],
    );
    let message = panic_message(|| support::run(&present_dir.join("a.sisu"), false));
    assert!(message.contains("present.txt"), "{message}");
}

/// GIVEN a run case with `a.files/data.txt`, `a.files/d/keep.txt`, matching `a.expect/`, and
/// `// absent: extra.txt`
/// WHEN `support::run` and `support::memory_with` run the case more than once
/// THEN each build runs in its own fresh scratch directory copied from `a.files/`, and the
/// source directory stays unchanged
#[test]
fn each_run_should_start_from_a_fresh_copy() {
    let dir = fixture(
        "fresh_copy_per_run",
        &[
            (
                "a.sisu",
                "// absent: extra.txt\nfn main() {\n    print(1)\n}\n",
            ),
            ("a.out", "1\n"),
            ("a.files/data.txt", "clean\n"),
            ("a.files/d/keep.txt", "nested\n"),
            ("a.expect/data.txt", "clean\n"),
            ("a.expect/d/keep.txt", "nested\n"),
        ],
    );
    let source = dir.join("a.sisu");
    support::run(&source, false);

    let case_scratch = support::run_scratch_path(&source);
    let o0_scratch = case_scratch.join("O0");
    let o2_scratch = case_scratch.join("O2-mimalloc");
    assert_eq!(
        fs::read_to_string(o0_scratch.join("data.txt")).expect("reads O0 copy"),
        "clean\n"
    );
    assert_eq!(
        fs::read_to_string(o2_scratch.join("d/keep.txt")).expect("reads O2 nested copy"),
        "nested\n"
    );
    fs::write(o0_scratch.join("data.txt"), "dirty\n").expect("dirties O0 copy");
    fs::write(o0_scratch.join("extra.txt"), "leftover\n").expect("adds O0 leftover");
    fs::write(o2_scratch.join("data.txt"), "dirty\n").expect("dirties O2 copy");
    fs::write(o2_scratch.join("extra.txt"), "leftover\n").expect("adds O2 leftover");

    support::run(&source, false);
    assert_eq!(
        fs::read_to_string(dir.join("a.files/data.txt")).expect("reads source file"),
        "clean\n"
    );

    if cfg!(target_os = "linux") {
        let log = dir.join("pwd.log");
        let stub = valgrind_stub(
            &dir,
            &format!(
                "pwd >> '{}'\n\
                 test -f data.txt || exit 2\n\
                 test \"$(cat data.txt)\" = clean || exit 3\n\
                 test \"$(cat d/keep.txt)\" = nested || exit 4\n\
                 test ! -e extra.txt || exit 5\n\
                 echo dirty >> data.txt\n\
                 echo leftover > extra.txt\n\
                 shift 3\n\
                 exec \"$@\"",
                log.display()
            ),
        );
        // Second invocation must fail under `// absent: extra.txt` because the stub writes
        // `extra.txt` and dirties `data.txt`, proving `memory_with` checks the scratch dir.
        let message = panic_message(|| support::memory_with(&source, &stub));
        assert!(
            message.contains("data.txt") || message.contains("extra.txt"),
            "{message}"
        );
        let logged = fs::read_to_string(&log).expect("reads pwd log");
        let mem_root = support::memory_scratch_path(&source);
        assert!(
            logged.trim().starts_with(&*mem_root.to_string_lossy()),
            "stub ran in `{}` instead of under `{}`",
            logged.trim(),
            mem_root.display()
        );
        assert_eq!(
            fs::read_to_string(dir.join("a.files/data.txt")).expect("reads source file"),
            "clean\n"
        );
    }
}

struct TotalsCase {
    args: &'static [&'static str],
    exit: i32,
    stderr: &'static str,
    report: Option<(&'static str, &'static str)>,
    absent: &'static str,
}

fn check_totals_output(label: &str, out: &Output, scratch: &Path, case: &TotalsCase, stderr: bool) {
    let vg_stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(case.exit), "{label}: {vg_stderr}");
    assert_eq!(String::from_utf8_lossy(&out.stdout), "", "{label}");
    if stderr {
        assert_eq!(vg_stderr, case.stderr, "{label}");
    }
    if let Some((out_rel, out_content)) = case.report {
        assert_eq!(
            fs::read_to_string(scratch.join(out_rel)).expect("reads report file"),
            out_content,
            "{label}"
        );
    } else {
        assert!(
            !scratch.join(case.absent).exists(),
            "{label}: `{}` should not exist",
            case.absent
        );
    }
}

fn copy_totals_inputs(src: &Path, dst: &Path) {
    for entry in fs::read_dir(src).expect("reads totals.files") {
        let entry = entry.expect("reads totals.files entry");
        fs::copy(entry.path(), dst.join(entry.file_name()))
            .expect("copies input file into scratch directory");
    }
}

/// GIVEN `tests/run/totals.sisu` and its input files in a fresh scratch directory
/// WHEN the program runs with each argument list, with and without `-O2`, with `--rc-checks`,
/// and under Valgrind
/// THEN it exits with the expected code, writes the expected stderr, and creates or omits the
/// report file as expected
#[test]
fn totals_should_report_each_case() {
    const CASES: &[TotalsCase] = &[
        TotalsCase {
            args: &["r.txt", "a.txt", "b-good.txt"],
            exit: 0,
            stderr: "",
            report: Some(("r.txt", "a.txt: 60\nb-good.txt: 15\n")),
            absent: "r.txt",
        },
        TotalsCase {
            args: &["r.txt", "a.txt", "empty.txt"],
            exit: 0,
            stderr: "",
            report: Some(("r.txt", "a.txt: 60\nempty.txt: 0\n")),
            absent: "r.txt",
        },
        TotalsCase {
            args: &["r.txt", "missing.txt"],
            exit: 1,
            stderr: "error: cannot open \"missing.txt\": no such file or directory\n",
            report: None,
            absent: "r.txt",
        },
        TotalsCase {
            args: &["r.txt", "a.txt", "b.txt"],
            exit: 1,
            stderr: "error: b.txt:3: \"12x\" is not a number\n",
            report: None,
            absent: "r.txt",
        },
        TotalsCase {
            args: &["out/r.txt", "a.txt"],
            exit: 1,
            stderr: "error: cannot open \"out/r.txt\": no such file or directory\n",
            report: None,
            absent: "out",
        },
        TotalsCase {
            args: &["r.txt"],
            exit: 1,
            stderr: "error: usage: totals <out> <in>...\n",
            report: None,
            absent: "r.txt",
        },
    ];

    let run_dir = Path::new(RUN);
    let files_dir = run_dir.join("totals.files");
    let valgrind_o0 = compile_to_tmp(run_dir, "totals", false, support::VALGRIND_FLAGS);
    let valgrind_o2 = compile_to_tmp(run_dir, "totals", true, support::VALGRIND_FLAGS);
    let rc_checks = compile_to_tmp(run_dir, "totals", false, &["--rc-checks"]);
    let builds: &[(&str, &Path, bool)] = &[
        ("o0", &valgrind_o0, true),
        ("o2", &valgrind_o2, true),
        ("rc", &rc_checks, false),
    ];

    for (idx, case) in CASES.iter().enumerate() {
        for &(label, exe, check_valgrind) in builds {
            let scratch = empty_dir(&format!("totals_{idx}_{label}_native"));
            copy_totals_inputs(&files_dir, &scratch);
            let out = Command::new(exe)
                .current_dir(&scratch)
                .args(case.args)
                .output()
                .expect("runs totals");
            check_totals_output(
                &format!("case {idx} ({label} native)"),
                &out,
                &scratch,
                case,
                true,
            );

            if check_valgrind && cfg!(target_os = "linux") {
                let vg_scratch = empty_dir(&format!("totals_{idx}_{label}_valgrind"));
                copy_totals_inputs(&files_dir, &vg_scratch);
                let vg = Command::new("valgrind")
                    .current_dir(&vg_scratch)
                    .args([
                        "--leak-check=full",
                        "--errors-for-leak-kinds=definite,indirect,possible",
                        "--error-exitcode=99",
                    ])
                    .arg(exe)
                    .args(case.args)
                    .output()
                    .expect("runs totals under valgrind");
                check_totals_output(
                    &format!("case {idx} ({label} valgrind)"),
                    &vg,
                    &vg_scratch,
                    case,
                    false,
                );
            }
        }
    }
}
