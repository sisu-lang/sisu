//! End to end: `--codegen-units` splits a program into codegen units that are built on several
//! threads and linked, and a split build runs like one module. The tests read the raw IR of each
//! unit to see where a function is, and run both builds of a program to compare them.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

#[expect(dead_code, reason = "this binary uses only part of the shared helpers")]
mod scratch_path;
#[expect(dead_code, reason = "this binary uses only part of the shared helpers")]
mod support;

use support::{Invocation, fixture};

/// The `tests/run` case that every test of a split build here shares.
const CASE: &str = include_str!("run/codegen_units.sisu");
const CASE_OUT: &str = include_str!("run/codegen_units.out");

/// The units of `ir`, the text that `--emit ir` or `--emit ir-raw` printed with `--codegen-units`.
/// It splits `ir` at each `; codegen unit <k> of <n>` line and checks that the headers count from
/// 0 to `n - 1`, each with the same `n`.
fn units(ir: &str) -> Vec<&str> {
    let mut starts: Vec<usize> = Vec::new();
    let mut offset = 0;
    for line in ir.split_inclusive('\n') {
        if line.starts_with("; codegen unit ") {
            starts.push(offset);
        }
        offset += line.len();
    }
    let count = starts.len();
    let parts: Vec<&str> = (starts.iter().enumerate())
        .map(|(at, &start)| &ir[start..starts.get(at + 1).copied().unwrap_or(ir.len())])
        .collect();
    for (at, part) in parts.iter().enumerate() {
        let header = format!("; codegen unit {at} of {count}\n");
        assert!(part.starts_with(&header), "unit {at} of {count}:\n{part}");
        for invalid in ["internal hidden", "private hidden"] {
            assert!(
                !part.contains(invalid),
                "unit {at} of {count} contains invalid visibility header `{invalid}`:\n{part}"
            );
        }
    }
    parts
}

/// Whether the body of the function `name` in `unit` is an `available_externally` copy.
/// `None` if `unit` has no body of it.
fn copy_of(unit: &str, name: &str) -> Option<bool> {
    let text = support::function_text(unit, name)?;
    let header = text.lines().next().expect("a function has a header line");
    Some(header.contains("available_externally"))
}

/// Whether `unit` defines the function `name` itself, not as a copy.
fn defines(unit: &str, name: &str) -> bool {
    copy_of(unit, name) == Some(false)
}

/// Whether `unit` has an `available_externally` copy of the function `name`.
fn copies(unit: &str, name: &str) -> bool {
    copy_of(unit, name) == Some(true)
}

/// Whether `unit` defines `name` with `internal` linkage.
fn defines_internal(unit: &str, name: &str) -> bool {
    let Some(text) = support::function_text(unit, name) else {
        return false;
    };
    let header = text.lines().next().expect("a function has a header line");
    header.contains("internal") && !header.contains("hidden")
}

/// Whether `unit` has a `call` of the function `name`.
fn calls(unit: &str, name: &str) -> bool {
    let callee = format!("{}(", support::symbol(name));
    (unit.lines()).any(|line| line.contains(" call ") && line.contains(&callee))
}

/// Whether `unit` has the line `declare` of the function `name`.
fn declares(unit: &str, name: &str) -> bool {
    let callee = format!("{}(", support::symbol(name));
    (unit.lines()).any(|line| line.starts_with("declare ") && line.contains(&callee))
}

/// The text after the pipeline of a unit of `--emit ir`.
fn after_pipeline(unit: &str) -> &str {
    unit.split_once("\n; after ")
        .expect("a unit of `--emit ir` has an `; after` block")
        .1
}

/// The index of the one unit of `units` that defines `name`.
fn home(units: &[&str], name: &str) -> usize {
    let homes: Vec<usize> = (0..units.len())
        .filter(|&at| defines(units[at], name))
        .collect();
    assert_eq!(homes.len(), 1, "`{name}` should have one body: {homes:?}");
    homes[0]
}

/// The text before the pipeline of a unit of `--emit ir`.
fn before_pipeline(unit: &str) -> &str {
    unit.split("\n; after ").next().expect("a split has a head")
}

/// The right-hand side of the instruction that defines `%name` in `body`, one function of the IR.
fn definition<'a>(body: &'a str, name: &str) -> Option<&'a str> {
    let head = format!("%{name} = ");
    body.lines()
        .find_map(|line| line.trim_start().strip_prefix(head.as_str()))
}

/// The stdout of `sisu build <flags> <name>.sisu` run in `dir`, which must succeed.
fn emit(dir: &Path, name: &str, flags: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .current_dir(dir)
        .arg("build")
        .args(flags)
        .arg(format!("{name}.sisu"))
        .output()
        .expect("sisu starts");
    assert_eq!(
        out.status.code(),
        Some(0),
        "{flags:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("the IR is UTF-8")
}

/// Builds `<name>.sisu` in `dir` into `<name>-<tag>` with `flags`, and returns the executable and
/// the stderr of `sisu`.
fn build(dir: &Path, name: &str, tag: &str, flags: &[&str]) -> (PathBuf, String) {
    let exe = dir.join(format!("{name}-{tag}"));
    let stderr = support::compile(dir, name, &exe, flags);
    (exe, String::from_utf8_lossy(&stderr).into_owned())
}

/// Runs `exe` with no input.
fn run(exe: &Path) -> Output {
    Command::new(exe).output().expect("the program starts")
}

/// The source of `second` and a `main` that is larger than `second`: it prints ten lines and then
/// runs `call`, which calls `second` twice, since a function with one call site would go to the
/// unit of its caller. So `--codegen-units 2` puts `main` in unit 0 and `second` in unit 1.
fn with_larger_main(second: &str, call: &str) -> String {
    let prints = "    print(0)\n".repeat(10);
    format!("{second}\n\nfn main() {{\n{prints}    {call}\n}}\n")
}

/// GIVEN a program of nine functions and methods, with a class, a generic class and an `any`
/// value of an interface that inherits another, and a small function `twice` that `main` calls
/// WHEN it is built with `--codegen-units 4` and with `--codegen-units 1`, plain and with `-O2`
/// THEN the split build reports 4 codegen units, and the unit that defines `twice` is not the unit
/// of `main`, which calls it and, at `-O2`, has an `available_externally` copy of it
/// AND both executables print the lines of the case and exit with the same status
#[test]
fn split_build_should_run_like_one_module() {
    let dir = fixture(
        "split_build_should_run_like_one_module",
        &[("codegen_units.sisu", CASE)],
    );
    for (row, level) in [("plain", &[][..]), ("-O2", &["-O2"][..])] {
        let with = |extra: &[&'static str]| -> Vec<&'static str> {
            level.iter().chain(extra).copied().collect()
        };
        let (split, stderr) = build(
            &dir,
            "codegen_units",
            &format!("split{row}"),
            &with(&["--codegen-units", "4", "--timings"]),
        );
        assert!(
            stderr.lines().any(|l| l == "timings: codegen units: 4"),
            "{row}: {stderr}"
        );
        let (whole, _) = build(
            &dir,
            "codegen_units",
            &format!("whole{row}"),
            &with(&["--codegen-units", "1"]),
        );

        // `main` calls `twice` from another unit, which declares it, or at `-O2` has a copy.
        let check = |what: &str, all: &[&str], copied: bool| {
            let (twice, main) = (home(all, "twice"), home(all, "main"));
            assert_ne!(
                twice, main,
                "{row}, {what}: `twice` and `main` share a unit"
            );
            let has = if copied {
                copies(all[main], "twice")
            } else {
                declares(all[main], "twice")
            };
            assert!(
                has && calls(all[main], "twice"),
                "{row}, {what}: the unit of `main` should hold `twice` (copy: {copied}) and call it"
            );
        };
        let raw = emit(
            &dir,
            "codegen_units",
            &["--emit", "ir-raw", "--codegen-units", "4"],
        );
        check("raw IR", &units(&raw), false);
        if !level.is_empty() {
            let ir = emit(
                &dir,
                "codegen_units",
                &["--emit", "ir", "-O2", "--codegen-units", "4"],
            );
            let before: Vec<&str> = units(&ir).into_iter().map(before_pipeline).collect();
            check("IR before the pipeline", &before, true);
        }

        let [split, whole] = [split, whole].map(|exe| run(&exe));
        assert_eq!(
            String::from_utf8_lossy(&split.stdout),
            CASE_OUT,
            "{row}: split"
        );
        assert_eq!(
            String::from_utf8_lossy(&whole.stdout),
            CASE_OUT,
            "{row}: whole"
        );
        assert_eq!(split.status.code(), Some(0), "{row}");
        assert_eq!(split.status, whole.status, "{row}");
        assert_eq!(split.stderr, whole.stderr, "{row}");
    }
}

/// GIVEN the case program built with `--codegen-units 4`, plain, with `-O2` and with `--rc-checks`
/// WHEN each executable runs under Valgrind on Linux, on the system allocator
/// THEN it prints the lines of the case and Valgrind finds no error
/// AND the `--rc-checks` build, run without Valgrind, prints the same and exits 0
///
/// A `tests/run` case builds one module, so this test is the memory proof of a split build. A case
/// runs only its `-O2` build under Valgrind, and this test runs all three.
#[test]
fn split_build_should_pass_the_memory_checks() {
    let dir = fixture(
        "split_build_should_pass_the_memory_checks",
        &[("codegen_units.sisu", CASE)],
    );
    let split = ["--codegen-units", "4"];
    let valgrind = [
        support::VALGRIND_O0,
        support::VALGRIND_O2,
        support::VALGRIND_RC,
    ];
    for (tag, flags) in valgrind {
        let flags: Vec<&str> = flags.iter().chain(&split).copied().collect();
        let (exe, _) = build(&dir, "codegen_units", tag, &flags);
        let out = Invocation::default().run(&exe, true);
        assert_eq!(
            out.status.code(),
            Some(0),
            "{tag}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        // Valgrind arm64 runs `min` and `max` of a `nan` wrong; this case has none.
        assert_eq!(String::from_utf8_lossy(&out.stdout), CASE_OUT, "{tag}");
    }
    let (tag, flags) = support::RC_CHECKS;
    let flags: Vec<&str> = flags.iter().chain(&split).copied().collect();
    let (exe, _) = build(&dir, "codegen_units", tag, &flags);
    let out = run(&exe);
    assert_eq!(out.status.code(), Some(0), "{tag}");
    assert_eq!(String::from_utf8_lossy(&out.stdout), CASE_OUT, "{tag}");
    assert_eq!(out.stderr, b"", "{tag}");
}

/// GIVEN the case program built with `--sanitize address` and `--codegen-units 4`, plain, with
/// `-O2` and with `--rc-checks`
/// WHEN each executable runs on Linux
/// THEN it prints the lines of the case, exits 0 and writes nothing to stderr
///
/// `ASan` checks every unit of a split build, with no report of a leak or a memory error.
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "ASan works only on Linux")]
fn split_build_should_pass_under_asan() {
    let dir = fixture(
        "split_build_should_pass_under_asan",
        &[("codegen_units.sisu", CASE)],
    );
    for (tag, flags) in [support::ASAN_O0, support::ASAN_O2, support::ASAN_RC] {
        let flags: Vec<&str> = flags
            .iter()
            .copied()
            .chain(["--codegen-units", "4"])
            .collect();
        let (exe, _) = build(&dir, "codegen_units", tag, &flags);
        let out = Invocation::default().run_asan(&exe);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(0), "{tag}: {stderr}");
        assert_eq!(String::from_utf8_lossy(&out.stdout), CASE_OUT, "{tag}");
        assert_eq!(stderr, "", "{tag}");
    }
}

/// GIVEN `even` and `odd`, which call each other, and a `main` that calls both
/// WHEN the program is built with `--codegen-units 3`
/// THEN `even` and `odd` are in different units
/// AND with `-O2`, the unit of `even` has an `available_externally` body of `odd`, and the unit of
/// `odd` one of `even`
/// AND with `-O2` the program prints what it prints with `--codegen-units 1`
#[test]
fn mutual_recursion_across_units_should_run() {
    let source = "\
fn even(n: i64) -> bool {
    if n == 0 {
        true
    } else {
        odd(n - 1)
    }
}

fn odd(n: i64) -> bool {
    if n == 0 {
        false
    } else {
        even(n - 1)
    }
}

fn main() {
    print(even(10))
    print(odd(7))
    print(even(7))
}
";
    let dir = fixture(
        "mutual_recursion_across_units_should_run",
        &[("mutual.sisu", source)],
    );
    let ir = emit(
        &dir,
        "mutual",
        &["--emit", "ir-raw", "--codegen-units", "3"],
    );
    let all = units(&ir);
    assert_eq!(all.len(), 3);
    assert_ne!(home(&all, "even"), home(&all, "odd"));
    let ir = emit(
        &dir,
        "mutual",
        &["--emit", "ir", "-O2", "--codegen-units", "3"],
    );
    let before: Vec<&str> = units(&ir).into_iter().map(before_pipeline).collect();
    // `even` and `odd` are at `SMALL`, the largest size that a unit copies. A lower `SMALL` must
    // make them smaller, or this check must go.
    assert!(copies(before[home(&before, "even")], "odd"), "{ir}");
    assert!(copies(before[home(&before, "odd")], "even"), "{ir}");
    let outputs = ["1", "3"].map(|count| {
        let (exe, _) = build(&dir, "mutual", count, &["-O2", "--codegen-units", count]);
        run(&exe)
    });
    assert_eq!(
        String::from_utf8_lossy(&outputs[1].stdout),
        "true\ntrue\nfalse\n"
    );
    assert_eq!(outputs[0].stdout, outputs[1].stdout);
    assert_eq!(outputs[0].status.code(), Some(0));
    assert_eq!(outputs[1].status.code(), Some(0));
}

/// GIVEN a program whose hot loop calls a small function and prints a result that the function
/// computes
/// WHEN it is built with -O2 --codegen-units 2
/// THEN the raw IR puts the loop and the function in different units, with a call between them
/// AND the optimized IR of the loop's unit has no call to that function
/// AND the program prints the same result as with --codegen-units 1
/// AND the test fails when the copies of C6 are off
#[test]
fn small_function_of_another_unit_should_be_inlined() {
    let source = "\
fn step(i: i64) -> i64 {
    i * 3 + 1
}

fn main() {
    let mut sum = 0
    for i in 0..1000000 {
        sum += step(i) % 7 + step(0) % 1
    }
    print(sum)
}
";
    let dir = fixture(
        "small_function_of_another_unit_should_be_inlined",
        &[("hot_loop.sisu", source)],
    );
    let ir = emit(
        &dir,
        "hot_loop",
        &["--emit", "ir", "-O2", "--codegen-units", "2"],
    );
    let all = units(&ir);
    let before: Vec<&str> = all.iter().copied().map(before_pipeline).collect();
    let (step, main) = (home(&before, "step"), home(&before, "main"));
    assert_ne!(step, main, "`step` and `main` share a unit:\n{ir}");
    assert!(
        calls(before[main], "step"),
        "the loop should call `step`:\n{ir}"
    );
    assert!(
        !calls(after_pipeline(all[main]), "step"),
        "the unit of `main` should inline `step`:\n{ir}"
    );
    let outputs = ["1", "2"].map(|count| {
        let (exe, _) = build(&dir, "hot_loop", count, &["-O2", "--codegen-units", count]);
        run(&exe)
    });
    assert_eq!(outputs[0].status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&outputs[0].stdout), "2999998\n");
    assert_eq!(outputs[0].stdout, outputs[1].stdout);
}

/// The sieve of `bench/sieve`, with `main` that calls it once with a constant, then `extra`, and
/// eight large functions that nothing calls, so that one unit's share holds `sieve` and `main`.
fn sieve_with_pads(extra: &str) -> String {
    let mut source = format!(
        "\
fn sieve(n: i64) -> [bool] {{
    let mut is_prime = [true; n + 1]
    is_prime[0] = false
    is_prime[1] = false
    for i in 2..n + 1 {{
        if is_prime[i] {{
            let mut j = i * i
            while j <= n {{
                is_prime[j] = false
                j += i
            }}
        }}
    }}
    is_prime
}}

fn main() {{
    let mut count = 0
    for p in sieve(1000) {{
        if p {{ count += 1 }}
    }}
    print(count{extra})
}}
"
    );
    for pad in 0..8 {
        let sum = (0..80)
            .map(|k| format!("n + {k}"))
            .collect::<Vec<_>>()
            .join(" + ");
        let _ = writeln!(source, "fn pad{pad}(n: i64) -> i64 {{ {sum} }}");
    }
    source
}

/// GIVEN a sieve-shaped program: a large function `sieve` that `main` calls once with a constant,
/// next to eight large functions that nothing calls, so that one unit's share holds `sieve` and
/// `main`
/// WHEN `--emit ir -O2 --codegen-units 8` prints its units
/// THEN `sieve` and `main` are defined in the same unit
/// AND the optimized IR of that unit has no call to `sieve`
/// AND the executable prints the same primes as with `--codegen-units 1`
#[test]
fn hot_function_with_one_caller_should_share_its_callers_unit() {
    let source = sieve_with_pads("");
    let dir = fixture(
        "hot_function_with_one_caller_should_share_its_callers_unit",
        &[("sieve.sisu", &source)],
    );
    let ir = emit(
        &dir,
        "sieve",
        &["--emit", "ir", "-O2", "--codegen-units", "8"],
    );
    let all = units(&ir);
    let before: Vec<&str> = all.iter().copied().map(before_pipeline).collect();
    assert_eq!(all.len(), 8, "{ir}");
    let (sieve, main) = (home(&before, "sieve"), home(&before, "main"));
    assert_eq!(
        sieve, main,
        "`sieve` and `main` are in different units:\n{ir}"
    );
    assert!(
        !calls(after_pipeline(all[main]), "sieve"),
        "the unit of `main` should inline `sieve`:\n{ir}"
    );
    let outputs = ["1", "8"].map(|count| {
        let (exe, _) = build(&dir, "sieve", count, &["-O2", "--codegen-units", count]);
        run(&exe)
    });
    assert_eq!(String::from_utf8_lossy(&outputs[0].stdout), "168\n");
    assert_eq!(outputs[0].stdout, outputs[1].stdout);
}

/// GIVEN a program in 8 units where `sieve` is called only from the unit of `main`, and `twice`
/// is called from `main` in another unit
/// WHEN `--emit ir --codegen-units 8` prints its units
/// THEN `twice` is defined `hidden`, with external linkage, in its unit
/// AND `sieve` and the pads are defined `internal`
#[test]
fn function_should_be_external_only_when_another_unit_calls_it() {
    let mut source = sieve_with_pads(" + twice(1) + twice(2)");
    source.push_str("fn twice(n: i64) -> i64 {\n    let mut s = n\n");
    for k in 0..40 {
        let _ = writeln!(source, "    s += n * {k}");
    }
    source.push_str("    s\n}\n");
    let dir = fixture(
        "function_should_be_external_only_when_another_unit_calls_it",
        &[("sieve.sisu", &source)],
    );
    let ir = emit(&dir, "sieve", &["--emit", "ir", "--codegen-units", "8"]);
    let all = units(&ir);
    let before: Vec<&str> = all.iter().copied().map(before_pipeline).collect();
    let header = |name: &str| {
        let text = support::function_text(before[home(&before, name)], name)
            .expect("the owner has a body");
        text.lines().next().expect("a header line").to_owned()
    };
    assert_ne!(
        home(&before, "twice"),
        home(&before, "main"),
        "the premise: `twice` is in another unit than `main`:\n{ir}"
    );
    assert!(header("twice").contains("hidden"), "{}", header("twice"));
    assert!(!header("twice").contains("internal"), "{}", header("twice"));
    for name in ["sieve", "pad0", "pad7"] {
        assert!(header(name).starts_with("internal"), "{}", header(name));
    }
}

/// Four large functions that nothing calls, so that the greedy rule spreads a small program over
/// the units.
fn pads() -> String {
    let mut text = String::new();
    for pad in 0..4 {
        let sum: Vec<String> = (0..60).map(|k| format!("n + {k}")).collect();
        let _ = writeln!(text, "fn pad{pad}(n: i64) -> i64 {{ {} }}", sum.join(" + "));
    }
    text
}

/// Builds `source` with `--codegen-units 1` and with 4 and runs both. Before that it prints the raw
/// IR of the 4 units and checks that the unit which defines `method` is not a unit that calls it:
/// a helper of another unit calls it, and no `Call` of the mir names it.
fn written_method_across_units(test: &str, source: &str, method: &str, want: &str) {
    let dir = fixture(test, &[("helper.sisu", source)]);
    let ir = emit(
        &dir,
        "helper",
        &["--emit", "ir-raw", "--codegen-units", "4"],
    );
    let all = units(&ir);
    assert_eq!(all.len(), 4, "{ir}");
    let home = home(&all, method);
    let callers: Vec<usize> = (0..all.len())
        .filter(|&at| calls(all[at], method))
        .collect();
    assert!(
        !callers.is_empty() && !callers.contains(&home),
        "`{method}` is in unit {home} and unit(s) {callers:?} call it:\n{ir}"
    );
    let outputs = ["1", "4"].map(|count| {
        let (exe, _) = build(&dir, "helper", count, &["--codegen-units", count]);
        run(&exe)
    });
    assert_eq!(
        outputs[0].status.code(),
        Some(0),
        "one unit: {:?}",
        outputs[0]
    );
    assert_eq!(
        String::from_utf8_lossy(&outputs[0].stdout),
        want,
        "one unit"
    );
    assert_eq!(
        outputs[1].status, outputs[0].status,
        "4 units: {:?}",
        outputs[1]
    );
    assert_eq!(outputs[1].stdout, outputs[0].stdout, "4 units");
}

/// GIVEN a class with a written `Eq` and no `any` table, which an array comparison uses through a
/// helper
/// WHEN the program is built with `--codegen-units 4` and with `--codegen-units 1`
/// THEN the unit that defines `eq` is not a unit that calls it
/// AND both executables print the same lines
#[test]
fn written_eq_called_by_a_helper_in_another_unit_should_link_and_run() {
    let source = format!(
        "struct P: Eq {{
    v: i64
    fn eq(self, other: Self) -> bool {{ self.v == other.v }}
}}

fn check(a: P, b: P) -> bool {{
    [a] == [b]
}}

fn main() {{
    print(check(P(v: 1), P(v: 1)))
    print(check(P(v: 1), P(v: 2)))
}}
{}",
        pads()
    );
    written_method_across_units(
        "written_eq_called_by_a_helper_in_another_unit_should_link_and_run",
        &source,
        "P.eq",
        "true\nfalse\n",
    );
}

/// GIVEN a class with a written `Display` and no `any` table, which `print` uses through a helper
/// WHEN the program is built with `--codegen-units 4` and with `--codegen-units 1`
/// THEN the unit that defines `to_string` is not a unit that calls it
/// AND both executables print the same lines
#[test]
fn written_display_called_by_a_helper_in_another_unit_should_link_and_run() {
    let source = format!(
        "struct P: Display {{
    v: i64
    fn to_string(self) -> string {{ \"P{{self.v}}\" }}
}}

fn show(p: P) {{
    print(p)
}}

fn main() {{
    show(P(v: 1))
    show(P(v: 2))
}}
{}",
        pads()
    );
    written_method_across_units(
        "written_display_called_by_a_helper_in_another_unit_should_link_and_run",
        &source,
        "P.to_string",
        "P1\nP2\n",
    );
}

/// GIVEN the case program built at `-O2` with `--codegen-units 4`
/// WHEN `sisu` builds it three times, each in its own process: with `SISU_UNIT_ORDER=forward`,
/// with `SISU_UNIT_ORDER=reverse`, and with no such variable, each to the same file name in its
/// own directory
/// THEN the three executables are the same bytes
#[test]
fn executable_should_not_depend_on_unit_order() {
    let dir = fixture(
        "executable_should_not_depend_on_unit_order",
        &[("codegen_units.sisu", CASE)],
    );
    // One file name in three directories: macOS's linker signs each executable under its name.
    let [forward, reverse, threads] = [Some("forward"), Some("reverse"), None].map(|order| {
        let build = dir.join(format!("order-{}", order.unwrap_or("threads")));
        fs::create_dir_all(&build).expect("creates the build directory");
        let exe = build.join("codegen_units");
        let mut command = support::sisu(
            &dir,
            "codegen_units.sisu",
            &exe,
            &["-O2", "--codegen-units", "4"],
        );
        match order {
            Some(order) => command.env("SISU_UNIT_ORDER", order),
            None => command.env_remove("SISU_UNIT_ORDER"),
        };
        let out = command.output().expect("sisu starts");
        assert_eq!(out.status.code(), Some(0), "{order:?}: {out:?}");
        fs::read(&exe).expect("reads the executable")
    });
    assert!(forward == reverse, "forward and reverse differ");
    assert!(forward == threads, "forward and the threads differ");
}

/// GIVEN a function `boom` that panics, and a larger `main` that calls it
/// WHEN the program is built with `--codegen-units 2`, and with `--codegen-units 1`, and run
/// THEN unit 1 defines `boom` and unit 0 calls it
/// AND both runs exit with the same status and print the same panic line on stderr
#[test]
fn panic_in_another_unit_should_name_its_place() {
    let source = with_larger_main(
        "fn boom(n: i64) {\n    panic(\"bad {n}\")\n}",
        "boom(7)\n    boom(8)",
    );
    let dir = fixture(
        "panic_in_another_unit_should_name_its_place",
        &[("boom.sisu", &source)],
    );
    let ir = emit(&dir, "boom", &["--emit", "ir-raw", "--codegen-units", "2"]);
    let all = units(&ir);
    assert_eq!(home(&all, "boom"), 1);
    assert_eq!(home(&all, "main"), 0);
    assert!(calls(all[0], "boom"), "unit 0 should call `boom`");
    let [split, whole] = ["2", "1"].map(|count| {
        let (exe, _) = build(&dir, "boom", count, &["--codegen-units", count]);
        run(&exe)
    });
    assert_eq!(split.status.code(), Some(101));
    assert_eq!(split.status, whole.status);
    assert_eq!(split.stdout, whole.stdout);
    assert_eq!(split.stderr, whole.stderr);
    assert_eq!(
        String::from_utf8_lossy(&split.stderr),
        "sisu: panic at boom.sisu:2:5: bad 7\n"
    );
}

/// GIVEN a struct that holds an array of itself, which only a function of unit 1 makes and drops
/// WHEN the raw IR is printed with `--codegen-units 2`
/// THEN unit 1 has a drop function that loads `@sisu_rc.depth`, and unit 0 has none
/// AND unit 0 defines `@sisu_rc.depth` and `@sisu_rc.deferred` as hidden globals
/// AND unit 1 declares both as external hidden globals
#[test]
fn drop_depth_state_should_have_one_home() {
    let source = with_larger_main(
        "struct A {\n    _next: [A]\n}\n\nfn grow() -> i64 {\n    let a = A(_next: [])\n    let b = A(_next: [a])\n    b._next.len()\n}",
        "print(grow() + grow())",
    );
    let dir = fixture(
        "drop_depth_state_should_have_one_home",
        &[("deep.sisu", &source)],
    );
    let ir = emit(&dir, "deep", &["--emit", "ir-raw", "--codegen-units", "2"]);
    let all = units(&ir);
    assert_eq!(home(&all, "grow"), 1);
    let counts = |unit: &str| unit.contains("load i64, ptr @sisu_rc.depth");
    assert!(
        counts(all[1]),
        "unit 1 should have a counting drop function"
    );
    assert!(!counts(all[0]), "unit 0 should have none");
    for name in ["sisu_rc.depth", "sisu_rc.deferred"] {
        let has = |unit: &str, text: &str| {
            unit.lines()
                .any(|line| line.starts_with(&format!("@{name} = {text}")))
        };
        assert!(has(all[0], "hidden global"), "unit 0 defines `{name}`");
        assert!(
            has(all[1], "external hidden global"),
            "unit 1 declares `{name}`"
        );
    }
}

/// A program of `copies` functions of the same size and a `main` that calls them all, for a test
/// that needs a program above the size where the compiler splits a build by itself.
fn many_functions(copies: usize) -> String {
    let functions: String = (0..copies).fold(String::new(), |mut text, at| {
        let _ = writeln!(
            text,
            "fn work{at}(n: i64) -> i64 {{\n    let a = n + {at}\n    let b = a * 2\n    \
             if b > 10 {{\n        b - 1\n    }} else {{\n        b + 1\n    }}\n}}\n"
        );
        text
    });
    let calls: String = (0..copies).fold(String::new(), |mut text, at| {
        let _ = writeln!(text, "    sum += work{at}({at})");
        text
    });
    format!("{functions}fn main() {{\n    let mut sum = 0\n{calls}    print(sum)\n}}\n")
}

/// GIVEN a program of 2000 functions, which `sisu build` splits into several codegen units
/// WHEN `--emit ir -O2` and `--emit ir-raw` print it without `--codegen-units`
/// THEN the output has no `; codegen unit` line and equals the output with `--codegen-units 1`
/// AND the output of `--emit ir -O2` has one `; before default<O2>` line
///
/// 2000 copies are about twice `2 * UNIT_SIZE`, so a size rule applied to the IR output would
/// split them too.
#[test]
fn emit_ir_should_print_one_module_without_the_flag() {
    let source = many_functions(2000);
    let dir = fixture(
        "emit_ir_should_print_one_module_without_the_flag",
        &[("many.sisu", &source)],
    );
    let (_, stderr) = build(&dir, "many", "auto", &["--timings"]);
    let units: usize = (stderr.lines())
        .find_map(|line| line.strip_prefix("timings: codegen units: "))
        .and_then(|count| count.parse().ok())
        .unwrap_or_else(|| panic!("no codegen units line: {stderr}"));
    assert!(units > 1, "the build should split the program: {stderr}");
    for flags in [&["--emit", "ir", "-O2"][..], &["--emit", "ir-raw"]] {
        let plain = emit(&dir, "many", flags);
        let one: Vec<&str> = flags
            .iter()
            .chain(&["--codegen-units", "1"])
            .copied()
            .collect();
        assert!(plain == emit(&dir, "many", &one), "{flags:?}");
        assert!(!plain.contains("; codegen unit"), "{flags:?}");
        if flags.contains(&"-O2") {
            let headers = plain.lines().filter(|l| *l == "; before default<O2>");
            assert_eq!(headers.count(), 1);
        }
    }
}

/// GIVEN a program of 3 functions, where `main` calls each of the other two twice
/// WHEN it is built with `--codegen-units 64 --timings`
/// THEN it runs right and `sisu` reports 3 codegen units
#[test]
fn a_count_above_the_functions_should_build_and_run() {
    let source = "fn one() -> i64 {\n    1\n}\n\nfn two() -> i64 {\n    2\n}\n\nfn main() {\n    print(one() + one())\n    print(two() + two())\n    print(3)\n}\n";
    let dir = fixture(
        "a_count_above_the_functions_should_build_and_run",
        &[("few.sisu", source)],
    );
    let (exe, stderr) = build(&dir, "few", "64", &["--codegen-units", "64", "--timings"]);
    assert!(
        stderr.lines().any(|l| l == "timings: codegen units: 3"),
        "{stderr}"
    );
    let out = run(&exe);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "2\n4\n3\n");
}

/// GIVEN a program of 3 functions, where `main` calls each of the other two twice
/// AND a `PATH` whose `cc` writes a line to stderr and exits 1, and an empty `TMPDIR`
/// WHEN `sisu build --codegen-units 3` runs
/// THEN it exits 1 with the line of `cc`, so the link ran
/// AND `TMPDIR` holds no object file, so the link error removed all three
///
/// The test gives no `--linker`: `sisu` finds a missing linker before the compile, so the link
/// would not run.
#[test]
fn failed_link_of_a_split_build_should_remove_every_object() {
    let source = "fn one() -> i64 {\n    1\n}\n\nfn two() -> i64 {\n    2\n}\n\nfn main() {\n    print(one() + one())\n    print(two() + two())\n}\n";
    let dir = fixture(
        "failed_link_of_a_split_build_should_remove_every_object",
        &[("link.sisu", source)],
    );
    // The premise: the build has 3 units, so the failed link has 3 objects to remove.
    let ir = emit(&dir, "link", &["--emit", "ir-raw", "--codegen-units", "3"]);
    assert_eq!(units(&ir).len(), 3, "{ir}");
    let failing_cc = scratch_path::failing_cc("split_link_failure_path", "fake cc: the link fails");
    let tmp = scratch_path::empty_dir("split_link_failure_tmp");
    let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .current_dir(&dir)
        .env("PATH", &failing_cc)
        .env("TMPDIR", &tmp)
        .env_remove("COMPILER_PATH")
        .args(["build", "--codegen-units", "3"])
        .args(["link.sisu", "-o", "link-out"])
        .output()
        .expect("sisu starts");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("cc failed"), "{stderr}");
    assert!(stderr.contains("fake cc: the link fails"), "{stderr}");
    let left: Vec<_> = fs::read_dir(&tmp)
        .expect("reads TMPDIR")
        .map(|entry| entry.expect("reads an entry").file_name())
        .collect();
    assert_eq!(left, Vec::<std::ffi::OsString>::new());
}

/// GIVEN a program of 9 functions and methods
/// AND the limit `ulimit -v 524288` (512 MiB), under which `--codegen-units 1` builds it
/// WHEN `sisu build --codegen-units 64` builds it, with an empty `TMPDIR`
/// THEN it exits 0, because a thread that cannot start leaves its units to the calling thread
/// AND the executable prints the lines of the case
/// AND `TMPDIR` holds no object file
///
/// Each worker thread maps 64 MiB of stack, so the limit stops some of them from starting, but
/// only on a machine with 3 or more cores. With fewer cores, every worker starts and the test
/// proves less.
#[cfg(target_os = "linux")]
#[test]
fn split_build_should_succeed_when_threads_cannot_start() {
    let dir = fixture(
        "split_build_should_succeed_when_threads_cannot_start",
        &[("codegen_units.sisu", CASE)],
    );
    let tmp = scratch_path::empty_dir("limited_split_tmp");
    let exe = dir.join("limited");
    let out = Command::new("sh")
        .current_dir(&dir)
        .env("TMPDIR", &tmp)
        .args(["-c", "ulimit -c 0; ulimit -v 524288; exec \"$0\" \"$@\""])
        .arg(env!("CARGO_BIN_EXE_sisu"))
        .args(["build", "--codegen-units", "64", "codegen_units.sisu", "-o"])
        .arg(&exe)
        .output()
        .expect("sh starts");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    let ran = run(&exe);
    assert_eq!(String::from_utf8_lossy(&ran.stdout), CASE_OUT);
    let left: Vec<_> = fs::read_dir(&tmp)
        .expect("reads TMPDIR")
        .map(|entry| entry.expect("reads an entry").file_name())
        .collect();
    assert_eq!(left, Vec::<std::ffi::OsString>::new());
}

/// GIVEN a program that pushes 100 000 `unit` values into each of two `[unit]` arrays
/// WHEN `sisu build --emit ir -O2` builds it (default fast path and with `--rc-checks`)
/// THEN each allocation or reallocation size before the pipeline adds the header to capacity
///   times an element size of 0
/// AND each allocation, reallocation, and sized free after the pipeline gets only the 24 bytes of
///   the header
/// AND no store writes a `unit` element
#[test]
fn unit_array_should_allocate_no_payload() {
    let dir = fixture(
        "unit_array_should_allocate_no_payload",
        &[(
            "units.sisu",
            include_str!("run/unit_array_should_have_no_storage.sisu"),
        )],
    );
    let alloc_callees = ["@sisu_alloc_fast(", "@sisu_alloc(", "@sisu_realloc("];
    let sized_heap_callees = [
        "@sisu_alloc_small(",
        "@sisu_alloc_fast(",
        "@sisu_alloc(",
        "@sisu_realloc(",
        "@sisu_free(",
    ];
    for flags in [
        &["--emit", "ir", "-O2"][..],
        &["--emit", "ir", "-O2", "--rc-checks"][..],
    ] {
        let ir = emit(&dir, "units", flags);
        let mut elements = Vec::new();
        for body in before_pipeline(&ir).split("\ndefine ").skip(1) {
            for line in body.lines() {
                let Some((_, args)) = alloc_callees
                    .iter()
                    .find_map(|callee| line.split_once(callee))
                else {
                    continue;
                };
                // A size that is a value, not a constant: `add nuw i64 <mul>, <header>`.
                for size in args.split(", ").filter_map(|arg| arg.strip_prefix("i64 %")) {
                    let size = size.trim_end_matches(')');
                    let added =
                        definition(body, size).and_then(|add| add.strip_prefix("add nuw i64 %"));
                    let product = added.and_then(|add| add.split_once(',')).map(|(m, _)| m);
                    elements.extend(product.and_then(|m| definition(body, m)));
                }
            }
        }
        assert!(
            !elements.is_empty(),
            "{flags:?}: the IR should size an array block from its capacity:\n{ir}"
        );
        for product in &elements {
            assert!(
                product.starts_with("mul ") && product.ends_with(", 0"),
                "{flags:?}: an element of `unit` should have no bytes: {product}"
            );
        }
        let heap_calls: Vec<&str> = (after_pipeline(&ir).lines())
            .filter(|line| {
                line.contains(" call ")
                    && sized_heap_callees
                        .iter()
                        .any(|callee| line.contains(callee))
            })
            .collect();
        assert!(
            !heap_calls.is_empty(),
            "{flags:?}: the IR should allocate an array:\n{ir}"
        );
        for line in &heap_calls {
            let args = sized_heap_callees
                .iter()
                .find_map(|callee| line.split_once(callee).map(|(_, rest)| rest))
                .expect("the line calls a sized heap callee");
            let ints: Vec<&str> = (args.split(", "))
                .filter_map(|arg| arg.strip_prefix("i64 "))
                .map(|int| int.trim_end_matches(')'))
                .collect();
            // `sisu_alloc_small` and `sisu_alloc_fast` take only the size. `sisu_alloc` and
            // `sisu_free` take size then alignment. `sisu_realloc` takes old size, alignment,
            // then new size.
            let sizes = if line.contains("@sisu_realloc(") {
                vec![ints[0], ints[2]]
            } else {
                vec![ints[0]]
            };
            assert_eq!(
                sizes,
                vec!["24"; sizes.len()],
                "{flags:?}: a block of `unit` elements should hold only its header: {line}"
            );
        }
        assert!(
            !ir.lines()
                .any(|line| line.trim_start().starts_with("store {}")),
            "{flags:?}: no store should write a `unit` element:\n{ir}"
        );
    }
}

// r[verify attributes.inline.hint@642d]
/// GIVEN a `main` and an `@inline` `second` larger than `SMALL` that `--codegen-units 2` puts in
/// different units
/// WHEN the program is built with `--codegen-units 2 --emit ir` at `-O0` and `-O2`
/// THEN the unit of `main` holds no call of `second` after the pipeline
#[test]
fn inline_callee_should_be_inlined_across_units() {
    let second = "\
@inline
fn second(x: i64) -> i64 {
    let mut acc = x
    acc += 1
    acc += 2
    acc += 3
    acc += 4
    acc += 5
    acc += 6
    acc += 7
    acc += 8
    acc += 9
    acc
}";
    let prints = "    print(0)\n".repeat(25);
    let src = format!("{second}\n\nfn main() {{\n{prints}    print(second(1) + second(2))\n}}\n");
    let dir = fixture(
        "inline_callee_should_be_inlined_across_units",
        &[("case.sisu", &src)],
    );
    for (row, flags) in [
        ("-O0", &["--emit", "ir", "--codegen-units", "2"][..]),
        ("-O2", &["--emit", "ir", "-O2", "--codegen-units", "2"][..]),
    ] {
        let ir = emit(&dir, "case", flags);
        let all = units(&ir);
        let before: Vec<&str> = all.iter().copied().map(before_pipeline).collect();
        let after: Vec<&str> = all.iter().copied().map(after_pipeline).collect();
        let main_unit = home(&before, "main");
        let second_unit = 1 - main_unit;
        assert!(
            defines_internal(before[second_unit], "second"),
            "{row}: the owner unit should define `second` internally"
        );
        assert!(
            defines_internal(before[main_unit], "second"),
            "{row}: `main`'s unit should hold an internal copy of `second`"
        );
        assert!(
            !calls(after[main_unit], "second"),
            "{row}: `main`'s unit should hold no call of `second` after the pipeline:\n{}",
            after[main_unit]
        );
    }
}

/// GIVEN a `main` that calls an `@inline` `second` in another unit, where `second` calls a small
/// `helper`
/// WHEN the program is built with `--codegen-units 2` at `-O0` and `-O2`
/// THEN at `-O2` `main`'s unit copies both `second` and `helper`, and all four builds print the
/// expected result
#[test]
fn inline_callee_should_bring_its_small_callees_across_units() {
    let src = "\
fn helper(x: i64) -> i64 { x + 1 }

@inline
fn second(x: i64) -> i64 {
    let mut acc = helper(x)
    acc += 1
    acc += 2
    acc += 3
    acc += 4
    acc += 5
    acc += 6
    acc += 7
    acc += 8
    acc += 9
    acc
}

fn main() {
    let mut total = 0
    for i in 0..5 {
        total += second(i) + second(i + 1)
    }
    print(total)
}
";
    let dir = fixture(
        "inline_callee_should_bring_its_small_callees_across_units",
        &[("case.sisu", src)],
    );
    let ir_o2 = emit(
        &dir,
        "case",
        &["--emit", "ir", "-O2", "--codegen-units", "2"],
    );
    let before_o2: Vec<&str> = units(&ir_o2).into_iter().map(before_pipeline).collect();
    let main_unit = home(&before_o2, "main");
    let second_unit = 1 - main_unit;
    assert_eq!(home(&before_o2, "helper"), second_unit);
    assert!(defines_internal(before_o2[second_unit], "second"));
    assert!(defines_internal(before_o2[main_unit], "second"));
    assert!(copies(before_o2[main_unit], "helper"));
    for (tag, flags) in [
        ("o0-split", &["--codegen-units", "2"][..]),
        ("o0-whole", &["--codegen-units", "1"][..]),
        ("o2-split", &["-O2", "--codegen-units", "2"][..]),
        ("o2-whole", &["-O2", "--codegen-units", "1"][..]),
    ] {
        let (exe, _) = build(&dir, "case", tag, flags);
        let out = run(&exe);
        assert_eq!(out.status.code(), Some(0), "{tag}");
        assert_eq!(String::from_utf8_lossy(&out.stdout), "485\n", "{tag}");
    }
}

/// GIVEN an `@inline` chain whose links are split across two codegen units
/// WHEN the program is built with `--emit ir --codegen-units 2` at `-O0`
/// THEN no non-pinned `@inline` link is exported as `hidden`, each cross-unit copy is `internal`,
/// AND after the pipeline neither unit keeps a definition of any `@inline` link
#[test]
fn inline_chain_across_units_should_not_export_links() {
    let mut src = String::new();
    let mut last = "x".to_string();
    for i in 1..=6 {
        let _ = writeln!(
            src,
            "@inline\nfn f{i}(x: i64) -> i64 {{\n    let mut a = {last}\n    a += {i}\n    a += {i}\n    a\n}}"
        );
        last = format!("f{i}(x)");
    }
    src.push_str("\nfn main() {\n");
    for _ in 0..25 {
        src.push_str("    print(0)\n");
    }
    src.push_str("    print(f6(1) + f6(2) + f5(3) + f4(4) + f3(5) + f2(6) + f1(7))\n}\n");
    let dir = fixture(
        "inline_chain_across_units_should_not_export_links",
        &[("case.sisu", &src)],
    );
    let ir = emit(&dir, "case", &["--emit", "ir", "--codegen-units", "2"]);
    let all = units(&ir);
    assert_eq!(all.len(), 2, "{ir}");
    let before: Vec<&str> = all.iter().copied().map(before_pipeline).collect();
    let after: Vec<&str> = all.iter().copied().map(after_pipeline).collect();
    let names = ["f1", "f2", "f3", "f4", "f5", "f6"];
    let mut saw_cross_unit_copy = false;
    for name in names {
        let mut defined_in = 0;
        for unit in &before {
            if let Some(text) = support::function_text(unit, name) {
                defined_in += 1;
                let header = text.lines().next().expect("a function has a header line");
                assert!(
                    header.contains("internal")
                        && !header.contains("hidden")
                        && !header.contains("available_externally"),
                    "`{name}` should be defined `internal`, not exported or `available_externally`:\n{header}"
                );
            }
        }
        if defined_in == 2 {
            saw_cross_unit_copy = true;
        }
        for (idx, unit) in after.iter().enumerate() {
            assert!(
                support::function_text(unit, name).is_none(),
                "unit {idx} should inline and delete `{name}` at -O0:\n{unit}"
            );
        }
    }
    assert!(
        saw_cross_unit_copy,
        "at least one `@inline` link should be copied across units:\n{ir}"
    );
}

/// GIVEN a pinned `@inline` method `S.m` used through `any I` in `main` and called directly from
/// a second function across `--codegen-units 4`
/// WHEN the program is built and `--emit ir-raw` is inspected
/// THEN the program builds and prints the expected output
/// AND no unit contains `internal hidden`
/// AND the calling unit defines an `internal` copy of `S.m` without `hidden`
#[test]
fn pinned_inline_copy_should_not_be_internal_hidden() {
    let src = "\
interface I {
    fn m(self) -> i64
}

struct S: I {
    x: i64

    @inline
    fn m(self) -> i64 {
        let mut acc = self.x
        acc += 1
        acc += 2
        acc += 3
        acc += 4
        acc += 5
        acc
    }
}

fn via_any(v: any I) -> i64 {
    v.m()
}

fn direct(s: S) -> i64 {
    print(0)
    print(1)
    print(2)
    print(3)
    print(4)
    print(5)
    print(6)
    print(7)
    print(8)
    print(9)
    s.m() + s.m()
}

fn main() {
    let s = S(x: 10)
    print(via_any(s))
    print(direct(s))
}
";
    let dir = fixture(
        "pinned_inline_copy_should_not_be_internal_hidden",
        &[("case.sisu", src)],
    );
    let raw = emit(&dir, "case", &["--emit", "ir-raw", "--codegen-units", "4"]);
    assert!(
        !raw.contains("internal hidden"),
        "raw IR must not contain `internal hidden`:\n{raw}"
    );
    let all = units(&raw);
    let caller_unit = home(&all, "direct");
    assert!(
        defines_internal(all[caller_unit], "S.m"),
        "the calling unit should define an `internal` copy of `S.m` without `hidden`:\n{}",
        all[caller_unit]
    );
    let (exe, _) = build(&dir, "case", "split", &["--codegen-units", "4"]);
    let out = run(&exe);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "25\n0\n1\n2\n3\n4\n5\n6\n7\n8\n9\n50\n"
    );
}

/// GIVEN synthetic split IR with valid and invalid local visibility headers
/// WHEN `units` parses each split unit
/// THEN it rejects `internal hidden` and `private hidden` and accepts plain headers
#[test]
fn units_should_reject_internal_or_private_hidden_headers() {
    for invalid in ["internal hidden", "private hidden"] {
        let ir =
            format!("; codegen unit 0 of 1\ndefine {invalid} void @sisu.f() {{\n  ret void\n}}\n");
        let err = std::panic::catch_unwind(|| units(&ir))
            .expect_err("invalid visibility header should panic");
        let msg = err
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| err.downcast_ref::<&str>().copied())
            .expect("panic payload should be a string");
        assert!(
            msg.contains(invalid) && msg.contains("invalid visibility header"),
            "unexpected panic message for `{invalid}`: {msg}"
        );
    }

    let valid = "; codegen unit 0 of 1\n\
                 define internal void @sisu.a() {\n  ret void\n}\n\
                 define private void @sisu.b() {\n  ret void\n}\n";
    let parsed = std::panic::catch_unwind(|| units(valid))
        .expect("plain internal and private headers should pass");
    assert_eq!(parsed.len(), 1);
}

/// GIVEN `interface_extensions.sisu` and a struct `S: I, J` calling `tag` from both `extend I`
///   and `extend J`
/// WHEN each program is built with `--codegen-units 2` and run
/// THEN both builds succeed and print the expected output
#[test]
fn interface_extensions_should_link_across_codegen_units() {
    let ext_dir = fixture(
        "interface_extensions_own_wins_cgu2",
        &[(
            "interface_extensions.sisu",
            include_str!("run/interface_extensions.sisu"),
        )],
    );
    let (ext_exe, _) = build(
        &ext_dir,
        "interface_extensions",
        "2",
        &["--codegen-units", "2"],
    );
    let ext_out = run(&ext_exe);
    assert_eq!(ext_out.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&ext_out.stdout),
        include_str!("run/interface_extensions.out")
    );

    let both_src = "\
interface I {}
interface J {}
extend I {
    fn tag(self) -> i64 { 1 }
}
extend J {
    fn tag(self) -> i64 { 2 }
}
struct S: I, J {}
fn via_i<T: I>(t: T) -> i64 { t.tag() }
fn via_j<T: J>(t: T) -> i64 { t.tag() }
fn main() {
    let s = S()
    print(via_i(s))
    print(via_j(s))
}
";
    let both_dir = fixture(
        "interface_extensions_two_ifaces_cgu2",
        &[("two_ifaces.sisu", both_src)],
    );
    let (both_exe, _) = build(&both_dir, "two_ifaces", "2", &["--codegen-units", "2"]);
    let both_out = run(&both_exe);
    assert_eq!(both_out.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&both_out.stdout), "1\n2\n");
}

/// GIVEN `for_iterators.sisu`
/// WHEN the program is built with `--codegen-units 2` and run
/// THEN the build succeeds with exit code 0 and prints `for_iterators.out`
#[test]
fn for_iterators_should_link_across_codegen_units() {
    let dir = fixture(
        "for_iterators_cgu2",
        &[("for_iterators.sisu", include_str!("run/for_iterators.sisu"))],
    );
    let (exe, _) = build(&dir, "for_iterators", "2", &["--codegen-units", "2"]);
    let out = run(&exe);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        include_str!("run/for_iterators.out")
    );
}

/// GIVEN `closure_conformance_names.sisu` with closures in conformances sharing method names
/// WHEN built with `--codegen-units 2` and `--rc-checks` and run
/// THEN both builds succeed with exit code 0 and print `closure_conformance_names.out`
#[test]
fn closure_conformance_names_should_link_across_codegen_units() {
    let dir = fixture(
        "closure_conformance_names_cgu2",
        &[(
            "closure_conformance_names.sisu",
            include_str!("run/closure_conformance_names.sisu"),
        )],
    );
    let (exe, _) = build(
        &dir,
        "closure_conformance_names",
        "2-rc",
        &["--codegen-units", "2", "--rc-checks"],
    );
    let out = run(&exe);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        include_str!("run/closure_conformance_names.out")
    );
}

/// GIVEN a failing `main(mut args: [string]) -> unit | CountErr` with padding functions
/// WHEN built with `--codegen-units 2` and run with one argument
/// THEN it links across units, exits 1, and prints `error: count 2` to stderr
#[test]
fn failing_main_with_args_should_link_across_units() {
    let source = format!(
        "struct CountErr: Error {{
    n: i64

    fn to_string(self) -> string {{
        \"count {{self.n}}\"
    }}
}}

fn helper(mut args: [string]) -> unit | CountErr {{
    args.push(\"extra\")
    if args.len() > 0 {{
        fail CountErr(n: args.len())
    }}
}}

fn main(mut args: [string]) -> unit | CountErr {{
    helper(mut args)?
}}
{}",
        pads()
    );
    let dir = fixture(
        "failing_main_with_args_cgu2",
        &[("failing_main.sisu", &source)],
    );
    let (exe, _) = build(
        &dir,
        "failing_main",
        "2-rc",
        &["--codegen-units", "2", "--rc-checks"],
    );
    let out = Command::new(&exe)
        .arg("one")
        .output()
        .expect("the program starts");
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
    assert_eq!(String::from_utf8_lossy(&out.stderr), "error: count 2\n");
}
