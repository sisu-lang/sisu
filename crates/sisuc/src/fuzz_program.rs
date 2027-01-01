//! The entry point of the program fuzz target. It generates a Sisu program from the input bytes.
//! It builds the program and its rewritten copy five ways: at O0, at `-O2` in one unit, with
//! `--rc-checks`, at `-O2` in four units and with `--no-take`. It runs each build and panics on a
//! breach of a property (ADR 0033).
//! Each property has the name of its check. The clean check is that the program checks clean. The
//! verify check is that it compiles to a module LLVM verifies. The exit check is that every build
//! exits 0 or 101, and all five the same way. The rewrite check is that the rewritten copy runs as
//! the program does. The answer check is that the program prints the known integer answers. Each
//! call of an interface's requirement, in `shapes` or in a generic function it calls, prints the
//! values of the method it should reach. One value is its result, where the method has an `i64` or
//! `string` result. A `T` result counts when the argument of the conformance is one of them. The
//! other value is the one that the method writes to a `mut` parameter. The bound check is that a
//! copy where one argument breaks the bound of its type parameter gets only E0154, at that
//! argument. The single-mistake check is that a copy of the program with one injected mistake
//! gives the errors of that mistake (ADR 0054). A copy with two mistakes in two functions gives
//! the errors of both. Extra errors are allowed.
//! The join-order check is that the program, with the members of each join in the other order,
//! checks clean.

use std::fmt::{self, Write as _};
use std::fs::{self, File};
use std::io::{self, Write as _};
use std::os::unix::process::ExitStatusExt;
use std::panic::PanicHookInfo;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::sync::{Arc, Mutex, Once, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use rustc_hash::FxHashMap;

use crate::codegen::OptLevel;
use crate::diagnostic::{Diagnostic, Severity};
use crate::generate::{self, Answer, BoundSite, Generated, Kind, Known, Mistake};
use crate::report::{Format, Reporter};
use crate::source::LineIndex;
use crate::timings::Timings;
use crate::tir::Program;
use crate::{Backend, compile, fresh_names, front_end, fuzz, run};

/// How long a run may take (decision 5): a program within budget takes milliseconds.
const LIMIT: Duration = Duration::from_secs(10);

/// The five builds of a program, by the flags that make them. The `-O2` build is one codegen unit.
/// The fourth splits into four with copies of small functions. The fifth is O0 with takes off
/// (`--no-take`).
const BUILDS: [(&str, Backend); 5] = [
    (
        "O0",
        Backend {
            level: OptLevel::O0,
            rc_checks: false,
            linker: None,
            allocator: None,
            sanitize: None,
            units: None,
            takes: crate::mir::Takes::On,
        },
    ),
    (
        "-O2",
        Backend {
            level: OptLevel::O2,
            rc_checks: false,
            linker: None,
            allocator: None,
            sanitize: None,
            units: Some(1),
            takes: crate::mir::Takes::On,
        },
    ),
    (
        "--rc-checks",
        Backend {
            level: OptLevel::O0,
            rc_checks: true,
            linker: None,
            allocator: None,
            sanitize: None,
            units: None,
            takes: crate::mir::Takes::On,
        },
    ),
    (
        "-O2 --codegen-units 4",
        Backend {
            level: OptLevel::O2,
            rc_checks: false,
            linker: None,
            allocator: None,
            sanitize: None,
            units: Some(4),
            takes: crate::mir::Takes::On,
        },
    ),
    (
        "--no-take",
        Backend {
            level: OptLevel::O0,
            rc_checks: false,
            linker: None,
            allocator: None,
            sanitize: None,
            units: None,
            takes: crate::mir::Takes::Off,
        },
    ),
];

/// How a run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Exit {
    Code(i32),
    Signal(i32),
    TimedOut,
}

/// What a run of one build did.
#[derive(Debug)]
struct Run {
    exit: Exit,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

/// A property that `judge` checks, by the name of its check. The verify check has no variant:
/// `fuzz::assert_compiles` panics when it fails.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Property {
    /// The program and its rewritten copy check clean.
    Clean,
    /// Every build exits 0 or 101, and all five the same way.
    Exit,
    /// The rewritten copy runs as the program does.
    Rewrite,
    /// The program prints the answers that the generator worked out.
    Answer,
    /// A broken bound gives only E0154, at its argument.
    Bound,
    /// One injected mistake gives its expected errors, and a two-function control gives both
    /// (ADR 0054).
    SingleMistake,
    /// The program has no error with the members of each join in the other order.
    JoinOrder,
}

impl fmt::Display for Property {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Property::Clean => "the clean check",
            Property::Exit => "the exit check",
            Property::Rewrite => "the rewrite check",
            Property::Answer => "the answer check",
            Property::Bound => "the bound check",
            Property::SingleMistake => "the single-mistake check",
            Property::JoinOrder => "the join-order check",
        })
    }
}

/// A breach of `property`.
#[derive(Debug)]
struct Failure {
    property: Property,
    detail: String,
    /// The broken copy of a failure of the bound check or the single-mistake check, for the dump.
    broken: Option<String>,
}

impl Failure {
    fn new(property: Property, detail: String) -> Failure {
        Failure {
            property,
            detail,
            broken: None,
        }
    }
}

/// The input `program` is judging, for the panic hook.
struct Current {
    /// Shared, so that `judge` reads it with the lock released.
    generated: Arc<Generated>,
    /// The input's temporary directory.
    dir: PathBuf,
    /// Set by a property failure before its panic: the property line and the failed builds.
    failure: Option<(String, String)>,
    /// The broken copy that the bound check or the single-mistake check checks now, or the one that
    /// failed it. None before and after those checks.
    broken: Option<String>,
}

/// The input being judged. A static, not a thread local, so that a panic on a codegen worker
/// finds it too. One input runs at a time in a process. The lock is never held while `judge`
/// runs, and the panic hook only tries it.
static CURRENT: Mutex<Option<Current>> = Mutex::new(None);

/// Generates a program from `data`, builds it and its rewritten copy four ways against
/// `runtime`, runs each build and panics on a breach of a property. The four are O0, -O2 in one
/// codegen unit, --rc-checks, and -O2 in four codegen units.
/// The caller runs it on a `STACK_SIZE` thread, as for `fuzz_front_end`.
#[cfg_attr(
    not(feature = "fuzz"),
    expect(
        unreachable_pub,
        reason = "`lib.rs` re-exports it under the fuzz feature"
    )
)]
pub fn program(data: &[u8], runtime: &Path) {
    program_in(data, runtime, &std::env::temp_dir());
}

/// `program`, with the input's temporary directory made in `tmp`.
fn program_in(data: &[u8], runtime: &Path, tmp: &Path) {
    run_generated(generate::generate(data), runtime, tmp);
}

fn run_generated(generated: Generated, runtime: &Path, tmp: &Path) {
    install_hook();
    let dir = run::private_dir(tmp, fresh_names(""))
        .unwrap_or_else(|e| panic!("the fuzzer should make its temporary directory: {e}"));
    let _clear = Clear(dir.clone());
    let generated = Arc::new(generated);
    set_current(Some(Current {
        generated: Arc::clone(&generated),
        dir: dir.clone(),
        failure: None,
        broken: None,
    }));
    if let Err((failure, builds)) = judge(&generated, runtime, &dir) {
        let property = failure.property;
        if let Some(current) = CURRENT
            .lock()
            .expect("the lock should not be poisoned")
            .as_mut()
        {
            current.failure = Some((format!("{property}: {}", failure.detail), builds));
            current.broken = failure.broken;
        }
        panic!("program fuzzer: {property} failed");
    }
}

/// Sets the copy that the checker reads next, or none. A checker panic then leaves it in the dump
/// as `broken.sisu`. Nothing is set when no input is being judged.
fn note_broken(text: Option<&str>) {
    if let Some(current) = CURRENT
        .lock()
        .expect("the lock should not be poisoned")
        .as_mut()
    {
        current.broken = text.map(str::to_string);
    }
}

/// Sets the input that the panic hook records.
fn set_current(current: Option<Current>) {
    *CURRENT.lock().expect("the lock should not be poisoned") = current;
}

/// Clears the input and removes its directory when `program` returns or unwinds.
struct Clear(PathBuf);

impl Drop for Clear {
    fn drop(&mut self) {
        set_current(None);
        // The panic hook may have removed it already, and a leftover temporary directory must
        // not turn a pass into a panic, or a panic into an abort.
        drop(fs::remove_dir_all(&self.0));
    }
}

/// Installs, once, a panic hook in front of the one already set (libFuzzer's aborts, so code
/// after a compiler panic never runs): while `program` judges an input, on any thread, it prints
/// the record of decision 9, writes it to `SISU_FUZZ_DUMP` when that is set, removes the input's
/// directory, then calls the earlier hook.
fn install_hook() {
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        let earlier = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            // `try_lock`: a panic on a worker never waits for a lock.
            if let Ok(current) = CURRENT.try_lock()
                && let Some(current) = current.as_ref()
            {
                leave_record(current, info);
            }
            earlier(info);
        }));
    });
}

/// Prints the failed property, or `compiler panic`, then the input, then the failed builds or the
/// compiler's panic `info`; writes the same to `SISU_FUZZ_DUMP` when it names a directory; and
/// removes the input's directory.
fn leave_record(current: &Current, info: &PanicHookInfo<'_>) {
    let Generated {
        program,
        rewritten,
        stdin,
        ..
    } = &*current.generated;
    let panic;
    let (first, builds) = if let Some((first, builds)) = &current.failure {
        (first.as_str(), builds.as_str())
    } else {
        panic = format!("{info}\n");
        ("compiler panic", panic.as_str())
    };
    let mut record = format!("{first}\n");
    section(&mut record, "program", program.as_bytes());
    section(&mut record, "rewritten", rewritten.as_bytes());
    section(&mut record, "stdin", stdin.as_bytes());
    record.push_str(builds);
    // A hook must not panic, so a failed write is only reported.
    drop(io::stderr().write_all(record.as_bytes()));
    if let Some(dump) = std::env::var_os("SISU_FUZZ_DUMP") {
        let dump = Path::new(&dump);
        let failure = format!("{first}\n{builds}");
        let written = fs::create_dir_all(dump).and_then(|()| {
            let broken = current.broken.as_deref().map(|text| ("broken.sisu", text));
            [
                ("program.sisu", program.as_str()),
                ("rewritten.sisu", rewritten.as_str()),
                ("stdin.txt", stdin.as_str()),
                ("failure.txt", failure.as_str()),
            ]
            .into_iter()
            .chain(broken)
            .try_for_each(|(name, text)| fs::write(dump.join(name), text))
        });
        if let Err(e) = written {
            drop(writeln!(
                io::stderr(),
                "cannot write {}: {e}",
                dump.display()
            ));
        }
    }
    drop(fs::remove_dir_all(&current.dir));
}

/// Appends `text` to `out` under the line `==> <name>`, ending in a line break.
fn section(out: &mut String, name: &str, text: &[u8]) {
    out.push_str("==> ");
    out.push_str(name);
    out.push('\n');
    out.push_str(&String::from_utf8_lossy(text));
    if !text.is_empty() && !text.ends_with(b"\n") {
        out.push('\n');
    }
}

/// The checks for `g`, built in `dir`. The single-mistake check runs after the bound check. The
/// join-order check runs after it, before the builds. A failure comes with the record of the
/// builds that showed it.
fn judge(g: &Generated, runtime: &Path, dir: &Path) -> Result<(), (Failure, String)> {
    let program = checked("program", &g.program).map_err(|f| (f, String::new()))?;
    let rewritten = checked("rewritten", &g.rewritten).map_err(|f| (f, String::new()))?;
    // Only checks, so before the builds that take most of the time.
    judge_bounds(g).map_err(|f| (f, String::new()))?;
    judge_mistakes(g).map_err(|f| (f, String::new()))?;
    judge_join_order(g).map_err(|f| (f, String::new()))?;
    // The checks passed, so a later panic has no broken copy to leave.
    note_broken(None);
    let stdin = dir.join("stdin.txt");
    fs::write(&stdin, &g.stdin).expect("the fuzzer should write the stdin to its own directory");
    let runs = judge_source("program", &g.program, &program, runtime, dir, &stdin)?;
    let copies = judge_source("rewritten", &g.rewritten, &rewritten, runtime, dir, &stdin)?;
    judge_pair(&runs[0], &copies[0])
        .map_err(|f| (f, record("program", &runs) + &record("rewritten", &copies)))?;
    judge_known(&runs[0], &g.known).map_err(|f| (f, record("program", &runs)))?;
    judge_marked(&runs, &g.expected).map_err(|f| (f, record("program", &runs)))?;
    judge_let_struct(&runs).map_err(|f| (f, record("program", &runs)))
}

/// The exit check for `source`, checked as `program`: its five builds in `dir`, run with `stdin`,
/// which it gives back.
fn judge_source(
    name: &str,
    source: &str,
    program: &Program,
    runtime: &Path,
    dir: &Path,
    stdin: &Path,
) -> Result<[Run; 5], (Failure, String)> {
    #[cfg_attr(not(test), expect(unused_mut, reason = "only a test forces a failure"))]
    let mut runs = builds(name, source, program, runtime, dir, stdin, LIMIT);
    #[cfg(test)]
    if FORCE.get() == Some(Force::Stdout) {
        runs[1].stdout = b"forced".to_vec();
    }
    match judge_builds(&runs) {
        Ok(()) => Ok(runs),
        Err(f) => Err((f, record(name, &runs))),
    }
}

/// `diagnostics` of `source`, named `name`, in text form.
fn render(name: &str, source: &str, diagnostics: &[Diagnostic]) -> String {
    let mut out = Vec::new();
    let mut reporter = Reporter::new(&mut out, Format::Text, false);
    reporter.diagnostics(&format!("{name}.sisu"), source, diagnostics);
    reporter.finish();
    String::from_utf8_lossy(&out).into_owned()
}

/// The bound check takes the copy of the program where `site` breaks the bound of its type
/// parameter. In it, the checker reports an error, each error is E0154, and each starts at the
/// replaced argument. Any other error is a cascade, as #283 was. Warnings do not count: a program
/// with an error has none of its own.
fn judge_site(g: &Generated, site: &BoundSite) -> Result<(), Failure> {
    #[cfg_attr(not(test), expect(unused_mut, reason = "only a test forces a failure"))]
    let mut broken = g.broken(site);
    #[cfg(test)]
    if FORCE.get() == Some(Force::Conforming) {
        // The argument as it was, which conforms: the property must fail.
        broken = g.program.clone() + generate::NO_BOUND_CLASS;
    }
    note_broken(Some(&broken));
    #[cfg(test)]
    assert!(
        FORCE.get() != Some(Force::CheckerPanic),
        "the forced checker panic in the bound check"
    );
    let (_, diagnostics) = front_end::front_end(&broken);
    let mut errors = diagnostics
        .iter()
        .filter(|d| d.severity() == Severity::Error)
        .peekable();
    let what = if errors.peek().is_none() {
        "reports no error"
    } else if errors.all(|d| d.code().as_str() == "E0154" && d.span().start() == site.at.start) {
        return Ok(());
    } else {
        "reports an error that is not E0154 at the argument"
    };
    let (line, col) = LineIndex::new(&broken).line_col(&broken, site.at.start);
    let replaced = &g.program[site.at.clone()];
    Err(Failure {
        broken: Some(broken.clone()),
        ..Failure::new(
            Property::Bound,
            format!(
                "the checker {what}, where `{}` replaces `{replaced}` at {line}:{col}, \
                 to break the bound `{}`\n{}",
                site.broken,
                site.bound,
                render("broken", &broken, &diagnostics),
            ),
        )
    })
}

/// The bound check for every bound site of `g`.
fn judge_bounds(g: &Generated) -> Result<(), Failure> {
    g.bound_sites
        .iter()
        .try_for_each(|site| judge_site(g, site))
}

/// The single-mistake check for `g`: each mistake alone, then the control (the first two mistakes
/// of different functions, together). Each must report its expected errors (ADR 0054). Extra
/// errors are allowed.
fn judge_mistakes(g: &Generated) -> Result<(), Failure> {
    g.mistakes.iter().try_for_each(|m| judge_edit(g, &[m]))?;
    let control = control_of(g);
    control.map_or(Ok(()), |pair| judge_edit(g, &pair))
}

/// The control of `g`: its first two mistakes, in kind order, of different functions. A copy of an
/// item is not in a control: a use of a name that is defined twice gets no checks, so the other
/// mistake can lose its error.
fn control_of(g: &Generated) -> Option<[&Mistake; 2]> {
    let mistakes: Vec<&Mistake> = (g.mistakes.iter())
        .filter(|m| m.kind != Kind::Duplicate)
        .collect();
    mistakes.iter().enumerate().find_map(|(i, &a)| {
        let b = mistakes[i + 1..].iter().find(|b| b.function != a.function);
        b.map(|&b| [a, b])
    })
}

/// The checker's errors on `g.program` with each of `mistakes` applied, against their errors. An
/// expected error matches an error with its code that starts at its offset, or at a run of `(`
/// that ends there. Each error matches at most one. Extra errors are allowed (ADR 0054).
///
/// The matching is linear: the expected errors are counted by code and offset, and each error
/// looks up the offsets of the run of `(` that starts at it.
fn judge_edit(g: &Generated, mistakes: &[&Mistake]) -> Result<(), Failure> {
    // From the last edit to the first, so that an edit leaves the offsets before it as they are.
    let mut edits = mistakes.to_vec();
    edits.sort_by_key(|m| std::cmp::Reverse(m.at.start));
    let mut changed = g.program.clone();
    for m in &edits {
        changed.replace_range(m.at.clone(), &m.by);
    }
    #[cfg(test)]
    if FORCE.get() == Some(Force::Conforming) {
        // The program as it was, which has no error: the property must fail.
        changed = g.program.clone();
    }
    note_broken(Some(&changed));
    #[cfg(test)]
    assert!(
        FORCE.get() != Some(Force::CheckerPanic),
        "the forced checker panic in the single-mistake check"
    );
    let (_, diagnostics) = front_end::front_end(&changed);
    #[cfg_attr(not(test), expect(unused_mut, reason = "only a test forces a failure"))]
    let mut errors: Vec<&Diagnostic> = (diagnostics.iter())
        .filter(|d| d.severity() == Severity::Error)
        .collect();
    #[cfg(test)]
    if FORCE.get() == Some(Force::QuietControl) && mistakes.len() == 2 {
        errors.clear();
    }
    // Each expected error: its code and its offset in `changed`, after the edits before it.
    let expected: Vec<(&str, usize)> = (mistakes.iter())
        .flat_map(|m| &m.errors)
        .map(|&(code, at)| {
            let shifted = (edits.iter().filter(|e| e.at.end <= at))
                .fold(at, |at, e| at - e.at.len() + e.by.len());
            (code, shifted)
        })
        .collect();
    let mut unmatched: FxHashMap<(&str, usize), usize> = FxHashMap::default();
    for &key in &expected {
        *unmatched.entry(key).or_default() += 1;
    }
    for error in &errors {
        let (code, start) = (error.code().as_str(), error.span().start());
        // The offsets of the run of `(` that starts at the error, and the one after it.
        let mut at = start;
        loop {
            if let Some(count) = unmatched.get_mut(&(code, at)).filter(|count| **count > 0) {
                *count -= 1;
                break;
            }
            if changed.as_bytes().get(at) != Some(&b'(') {
                break;
            }
            at += 1;
        }
    }
    let what = if errors.is_empty() {
        Some("reports no error".to_string())
    } else if let Some(&(code, at)) = (expected.iter()).find(|key| unmatched[key] > 0) {
        let (line, col) = LineIndex::new(&changed).line_col(&changed, at);
        Some(format!("misses {code} at {line}:{col}"))
    } else {
        None
    };
    if let Some(what) = what {
        let rendered = render("broken", &changed, &diagnostics);
        let detail = format!("{}the checker {what}\n{rendered}", describe(g, mistakes));
        return Err(Failure {
            broken: Some(changed),
            ..Failure::new(Property::SingleMistake, detail)
        });
    }
    Ok(())
}

/// Each of `mistakes` as a line: "`<by>` replaces `<old>` at <line>:<col> (<kind>)", with the
/// position in `g.program`.
fn describe(g: &Generated, mistakes: &[&Mistake]) -> String {
    let index = LineIndex::new(&g.program);
    let mut detail = String::new();
    for m in mistakes {
        let (line, col) = index.line_col(&g.program, m.at.start);
        let old = &g.program[m.at.clone()];
        let kind = m.kind.name();
        writeln!(
            detail,
            "`{}` replaces `{old}` at {line}:{col} ({kind})",
            m.by
        )
        .expect("a write to a string should not fail");
    }
    detail
}

/// The starts of the errors of `source`, in the checker's order. The copy is noted first, so that a
/// checker panic leaves it in the dump.
fn error_starts(source: &str) -> Vec<usize> {
    note_broken(Some(source));
    let (_, diagnostics) = front_end::front_end(source);
    (diagnostics.iter())
        .filter(|d| d.severity() == Severity::Error)
        .map(|d| d.span().start())
        .collect()
}

/// The join-order check for `g`: its program, which checks clean, has no error with the members
/// of each join swapped (`generate::swap_with`). The swap changes what the program does, so the
/// check only checks it. `??` reads its left side first, and the left side must be optional. So a
/// `??` swaps only when its probe has no error. The probe shows that the right side has a type of
/// its own, and that `a ?? b` has the type of `a`: the two sides are optionals of one type, and the
/// swap keeps the type. Any error of the swap stays and fails the check. The failure holds the
/// swapped program, which is the copy in the dump.
fn judge_join_order(g: &Generated) -> Result<(), Failure> {
    let Some(swapped) = generate::swap_with(&g.program, error_starts) else {
        return Ok(());
    };
    #[cfg_attr(not(test), expect(unused_mut, reason = "only a test forces a failure"))]
    let mut swapped = swapped;
    #[cfg(test)]
    if FORCE.get() == Some(Force::OrderBroken) {
        swapped += FORCED_ORDER_ERROR;
    }
    note_broken(Some(&swapped));
    let (_, diagnostics) = front_end::front_end(&swapped);
    let errors: Vec<Diagnostic> = (diagnostics.into_iter())
        .filter(|d| d.severity() == Severity::Error)
        .collect();
    if errors.is_empty() {
        return Ok(());
    }
    let rendered = render("swapped", &swapped, &errors);
    Err(Failure {
        broken: Some(swapped),
        ..Failure::new(
            Property::JoinOrder,
            format!("the checker rejects the program with each join swapped\n{rendered}"),
        )
    })
}

/// The clean check and the verify check: `source` checks with no error, W0010 or W0011, and its MIR
/// certifies and its module verifies, without and with `--rc-checks` (`fuzz::assert_compiles`
/// panics if not).
fn checked(name: &str, source: &str) -> Result<Program, Failure> {
    // Every generated function returns and every generated loop ends, so none may call itself
    // on every path, and no loop condition may stay unchanged.
    let endless = |d: &Diagnostic| matches!(d.code().as_str(), "W0010" | "W0011");
    let (program, diagnostics) = front_end::front_end(source);
    // A generated program reads each field of each struct.
    let unread = generate::unread_struct_fields(source, &diagnostics);
    let failure = |what: String| {
        // Other warnings are allowed, so the detail shows only what fails the property.
        let failing: Vec<Diagnostic> = diagnostics
            .iter()
            .filter(|d| {
                d.severity() == Severity::Error
                    || endless(d)
                    || unread.iter().any(|u| std::ptr::eq(*u, *d))
            })
            .cloned()
            .collect();
        let rendered = render(name, source, &failing);
        Failure::new(Property::Clean, format!("{what}\n{rendered}"))
    };
    let Some(program) = program else {
        return Err(failure(format!("the checker rejects the {name}")));
    };
    if let Some(d) = diagnostics.iter().find(|d| endless(d)) {
        let code = d.code().as_str();
        return Err(failure(format!("the checker reports {code} on the {name}")));
    }
    if !unread.is_empty() {
        return Err(failure(format!(
            "the {name} leaves a field of a struct unread"
        )));
    }
    fuzz::assert_compiles(&program, source);
    Ok(program)
}

/// Returns `"lld"` on Linux when `lld` passes the linker probe, or `None`.
const fn select_linker(is_linux: bool, lld_works: bool) -> Option<&'static str> {
    if is_linux && lld_works {
        Some("lld")
    } else {
        None
    }
}

/// Probes `lld` once per process and returns the linker flag value for `builds`.
fn preferred_linker() -> Option<&'static str> {
    static LINKER: OnceLock<Option<&'static str>> = OnceLock::new();
    *LINKER.get_or_init(|| {
        select_linker(
            cfg!(target_os = "linux"),
            crate::link::probe_linker(Some("lld")).is_ok(),
        )
    })
}

/// Copies `backend` with its `linker` field set to `linker`.
fn backend_with_linker(backend: &Backend, linker: Option<&str>) -> Backend {
    Backend {
        level: backend.level,
        rc_checks: backend.rc_checks,
        linker: linker.map(str::to_owned),
        allocator: backend.allocator,
        sanitize: backend.sanitize,
        units: backend.units,
        takes: backend.takes,
    }
}

/// Builds `program`, checked from `source`, four ways into `dir`, and runs each build with
/// `stdin` for at most `limit`.
fn builds(
    name: &str,
    source: &str,
    program: &Program,
    runtime: &Path,
    dir: &Path,
    stdin: &Path,
    limit: Duration,
) -> [Run; 5] {
    std::array::from_fn(|i| {
        let exe = dir.join(format!("{name}-{i}"));
        let backend = backend_with_linker(&BUILDS[i].1, preferred_linker());
        build(name, source, program, &backend, runtime, &exe);
        run(&exe, stdin, dir, limit)
    })
}

/// Builds `program`, checked from `source`, with `backend` into the executable `exe`, going
/// through an object file in `exe`'s directory.
fn build(
    name: &str,
    source: &str,
    program: &Program,
    backend: &Backend,
    runtime: &Path,
    exe: &Path,
) {
    #[cfg(test)]
    assert!(
        FORCE.get() != Some(Force::CompilerPanic),
        "a compiler panic forced by a test"
    );
    // `FORCE` is read on this thread; the panic is on another.
    #[cfg(test)]
    if FORCE.get() == Some(Force::WorkerPanic) {
        thread::scope(|scope| {
            scope.spawn(|| panic!("a compiler panic on a worker forced by a test"));
        });
    }
    let dir = exe
        .parent()
        .expect("an executable should be in a directory");
    compile(
        program,
        &format!("{name}.sisu"),
        source,
        runtime,
        exe,
        dir,
        backend,
        &mut Timings::off(),
    )
    .unwrap_or_else(|e| panic!("the fuzzer should build the {name}: {e}"));
}

/// Runs `exe` with `stdin` as its stdin, its stdout and stderr in files in `dir`, and kills it
/// once it has run for `limit`.
fn run(exe: &Path, stdin: &Path, dir: &Path, limit: Duration) -> Run {
    let (out, err) = (dir.join("stdout"), dir.join("stderr"));
    let open = |path: &Path| File::open(path).expect("the stdin file should be readable");
    let create =
        |path: &Path| File::create(path).expect("the fuzzer should create files in its directory");
    let mut child = Command::new(exe)
        .stdin(open(stdin))
        .stdout(create(&out))
        .stderr(create(&err))
        .spawn()
        .unwrap_or_else(|e| panic!("{} should start: {e}", exe.display()));
    let start = Instant::now();
    let exit = loop {
        if let Some(status) = child
            .try_wait()
            .expect("the fuzzer should wait for its child")
        {
            break exit(status);
        }
        if start.elapsed() >= limit {
            child.kill().expect("the fuzzer should kill its child");
            child.wait().expect("the fuzzer should reap its child");
            break Exit::TimedOut;
        }
        thread::sleep(Duration::from_millis(1));
    };
    let read = |path: &Path| fs::read(path).expect("the run's output should be readable");
    Run {
        exit,
        stdout: read(&out),
        stderr: read(&err),
    }
}

/// How `status` ended a run that did not time out.
fn exit(status: ExitStatus) -> Exit {
    match (status.code(), status.signal()) {
        (Some(code), _) => Exit::Code(code),
        (None, Some(signal)) => Exit::Signal(signal),
        (None, None) => unreachable!("a Unix process should end with a code or by a signal"),
    }
}

/// The exit check: each build exits 0 or with a Sisu panic, 101, so the `--rc-checks` build reports
/// no count fault or leak (102); and all five agree on exit, stdout and stderr exactly.
fn judge_builds(runs: &[Run; 5]) -> Result<(), Failure> {
    let fail = |detail: String| Err(Failure::new(Property::Exit, detail));
    for ((build, _), run) in BUILDS.iter().zip(runs) {
        if !matches!(run.exit, Exit::Code(0 | 101)) {
            return fail(format!("the {build} build exits with {:?}", run.exit));
        }
    }
    let first = &runs[0];
    for ((build, _), run) in BUILDS.iter().zip(runs).skip(1) {
        let differs = [
            ("exit", first.exit != run.exit),
            ("stdout", first.stdout != run.stdout),
            ("stderr", first.stderr != run.stderr),
        ];
        if let Some((what, _)) = differs.iter().find(|(_, differs)| *differs) {
            return fail(format!("the O0 and {build} builds differ in {what}"));
        }
    }
    Ok(())
}

/// The rewrite check: the program and its rewritten copy, each run the same way, exit the same way
/// and print the same, but for where a panic happened.
fn judge_pair(program: &Run, rewritten: &Run) -> Result<(), Failure> {
    let differs = [
        ("exit", program.exit != rewritten.exit),
        ("stdout", program.stdout != rewritten.stdout),
        ("stderr", unlocated(program) != unlocated(rewritten)),
    ];
    match differs.iter().find(|(_, differs)| *differs) {
        Some((what, _)) => Err(Failure::new(
            Property::Rewrite,
            format!("the program and its rewritten copy differ in {what}"),
        )),
        None => Ok(()),
    }
}

/// The prefix of the runtime's panic line, before its `<file>:<line>:<col>: <message>`.
const PANIC: &str = "sisu: panic at ";

/// `run`'s stderr, with the `<file>:<line>:<col>: ` taken out of the line of each `dbg` and of a
/// panic. The panic's is only from the last line, and only when the run exited 101. Any other
/// line compares as written.
fn unlocated(run: &Run) -> Vec<u8> {
    let stderr = &run.stderr;
    let body = stderr.strip_suffix(b"\n").unwrap_or(stderr);
    let last = body
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(0, |at| at + 1);
    let after = last + PANIC.len();
    let location = body[last..]
        .starts_with(PANIC.as_bytes())
        .then(|| body[after..].windows(2).position(|pair| pair == b": "))
        .flatten();
    let panic = match location {
        Some(end) if run.exit == Exit::Code(101) => {
            [&stderr[..after], &stderr[after + end + 2..]].concat()
        }
        _ => stderr.clone(),
    };
    panic
        .split_inclusive(|&b| b == b'\n')
        .flat_map(|line| &line[dbg_location(line)..])
        .copied()
        .collect()
}

/// The length of the `<file>.sisu:<line>:<col>: ` that starts `line` when `dbg` wrote it, else 0.
/// The file name holds no space, so a panic's line or a line of text that `eprint` wrote does not
/// start with one. A generated program's text holds no `:`.
fn dbg_location(line: &[u8]) -> usize {
    let digits = |from: usize| {
        line.get(from..)
            .unwrap_or_default()
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count()
    };
    let Some(name) = line.windows(6).position(|window| window == b".sisu:") else {
        return 0;
    };
    if line[..name].iter().any(u8::is_ascii_whitespace) {
        return 0;
    }
    let row = name + 6;
    let col = row + digits(row) + 1;
    let end = col + digits(col);
    let well_formed = digits(row) > 0 && line.get(col - 1) == Some(&b':') && digits(col) > 0;
    if well_formed && line[end..].starts_with(b": ") {
        end + 2
    } else {
        0
    }
}

/// The answer check: `run`, the program's O0 run, prints each known value site's line as the first
/// lines of its stdout, in order; and a panic site, when its `@k<n> panics` line is the last,
/// panics with the expected message, while a run that does not reach it panics before it.
/// Only those exact lines are read, so another line that starts with `@` changes nothing.
fn judge_known(run: &Run, known: &[Known]) -> Result<(), Failure> {
    let fail = |detail: String| Err(Failure::new(Property::Answer, detail));
    let stdout = String::from_utf8_lossy(&run.stdout);
    let stderr = String::from_utf8_lossy(&run.stderr);
    let mut lines = stdout.lines();
    for site in known {
        let marker = &site.marker;
        match &site.answer {
            Answer::Value(value) => {
                let line = format!("@{marker} {value}");
                if lines.next() != Some(line.as_str()) {
                    return fail(format!("stdout should print `{line}` here"));
                }
            }
            Answer::Panic(message) => {
                if run.exit != Exit::Code(101) {
                    return fail(format!(
                        "the panic site {marker} should panic, or one before it"
                    ));
                }
                let reached = stdout.lines().last() == Some(generate::panic_line(marker).as_str());
                let panicked = stderr.lines().last().is_some_and(|last| {
                    last.starts_with(PANIC) && last.ends_with(&format!(": {message}"))
                });
                if reached && !panicked {
                    return fail(format!(
                        "the panic site {marker} should panic with `{message}`"
                    ));
                }
            }
        }
    }
    Ok(())
}

/// Whether `line` is a marked line: `@d`, one or more digits and a space.
fn is_marked(line: &str) -> bool {
    line.strip_prefix("@d")
        .and_then(|rest| rest.split_once(' '))
        .is_some_and(|(number, _)| !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()))
}

/// The answer check for the calls of requirements: in each build of the program, the marked lines
/// of stdout (`is_marked`) are the first lines of `expected`, in order. A run that returns or
/// panics before `shapes` prints none, and one that stops inside it prints a prefix, so a shorter
/// list passes. A wrong value, a wrong order or an extra line fails, and the failure gives the
/// first line that differs and the line expected there.
// shortcut: `main`'s statements can print a line that matches, for example two interpolated parts
// `(char(e) ?? d)` with e = 64 and e = 100, then an integer part; no seed of 0..6000 does;
// upgrade when a run reports a false failure of the answer check. Then give `shapes` its own
// output check, for example after a fixed line that only `shapes` prints.
fn judge_marked(runs: &[Run], expected: &[String]) -> Result<(), Failure> {
    for ((build, _), run) in BUILDS.iter().zip(runs) {
        let stdout = String::from_utf8_lossy(&run.stdout);
        let printed = stdout.lines().filter(|line| is_marked(line));
        for (at, line) in printed.enumerate() {
            let detail = match expected.get(at) {
                Some(want) if want == line => continue,
                Some(want) => format!(
                    "the {build} build should print `{want}` as marked line {}, and it prints `{line}`",
                    at + 1
                ),
                None => format!(
                    "the {build} build prints `{line}` as marked line {}, and `shapes` prints only {} marked lines",
                    at + 1,
                    expected.len()
                ),
            };
            return Err(Failure::new(Property::Answer, detail));
        }
    }
    Ok(())
}

/// Checks that `@b<n> <bytes>` and `@a<n> <bytes>` lines match in order with identical bytes.
/// On exit 0 at least one pair must complete. On non-zero exit (a panicking run) at most one
/// trailing unclosed `@b<n>` is allowed while every completed pair must still match.
fn judge_let_struct(runs: &[Run]) -> Result<(), Failure> {
    fn split<'a>(line: &'a str, prefix: &str) -> Option<(&'a str, &'a str)> {
        let rest = line.strip_prefix(prefix)?;
        let (id, bytes) = rest.split_once(' ')?;
        (!id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())).then_some((id, bytes))
    }
    for ((build, _), run) in BUILDS.iter().zip(runs) {
        let stdout = String::from_utf8_lossy(&run.stdout);
        let mut pending: Option<(&str, &str)> = None;
        let mut pairs = 0usize;
        for line in stdout.lines() {
            if let Some((id, bytes)) = split(line, "@b") {
                if let Some((open_id, open_bytes)) = pending {
                    return Err(Failure::new(
                        Property::Answer,
                        format!(
                            "the {build} build printed `@b{id} {bytes}` before closing `@b{open_id} {open_bytes}`"
                        ),
                    ));
                }
                pending = Some((id, bytes));
            } else if let Some((id, bytes)) = split(line, "@a") {
                let Some((open_id, open_bytes)) = pending.take() else {
                    return Err(Failure::new(
                        Property::Answer,
                        format!("the {build} build printed `@a{id} {bytes}` with no open `@b{id}`"),
                    ));
                };
                if id != open_id {
                    return Err(Failure::new(
                        Property::Answer,
                        format!("the {build} build closed `@b{open_id}` with `@a{id}`"),
                    ));
                }
                if bytes != open_bytes {
                    return Err(Failure::new(
                        Property::Answer,
                        format!(
                            "the {build} build changed let struct pair {id}: `@b{id} {open_bytes}` != `@a{id} {bytes}`"
                        ),
                    ));
                }
                pairs += 1;
            }
        }
        if run.exit == Exit::Code(0) {
            if let Some((open_id, open_bytes)) = pending {
                return Err(Failure::new(
                    Property::Answer,
                    format!("the {build} build left `@b{open_id} {open_bytes}` unclosed"),
                ));
            }
            if pairs == 0 {
                return Err(Failure::new(
                    Property::Answer,
                    format!("the {build} build exited 0 with zero let struct check pairs"),
                ));
            }
        }
    }
    Ok(())
}

/// The builds of `name` in `runs`, each as its exit, stdout and stderr under `==>` lines.
fn record(name: &str, runs: &[Run; 5]) -> String {
    let mut out = String::new();
    for ((build, _), run) in BUILDS.iter().zip(runs) {
        let _ = writeln!(out, "==> {name} {build}: {:?}", run.exit);
        section(&mut out, &format!("{name} {build} stdout"), &run.stdout);
        section(&mut out, &format!("{name} {build} stderr"), &run.stderr);
    }
    out
}

/// A failure a test forces on `program`.
#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum Force {
    /// The program's -O2 run prints something else.
    Stdout,
    /// The build step panics, as a compiler bug would.
    CompilerPanic,
    /// Each bound site's replacement conforms to its bound, and each mistake's edit is not
    /// applied.
    Conforming,
    /// The build step panics on a thread of its own, as a codegen worker would.
    WorkerPanic,
    /// Each check of two mistakes together sees no error.
    QuietControl,
    /// The checker panics, as a compiler bug would, in the bound check and in the single-mistake
    /// check.
    CheckerPanic,
    /// The program with its joins swapped has an error, as an order bug would give.
    OrderBroken,
}

/// What the join-order check adds to the swapped program when `Force::OrderBroken` is set: a
/// function that reads a name that no item declares.
#[cfg(test)]
const FORCED_ORDER_ERROR: &str = "fn forced_order() { forced_missing }\n";

#[cfg(test)]
thread_local! {
    static FORCE: std::cell::Cell<Option<Force>> = const { std::cell::Cell::new(None) };
}

/// What `source` writes to its standard output, built at O0 and run once. For the tests of the
/// generator, which check the text of values.
#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
pub(crate) fn stdout_of(source: &str) -> Vec<u8> {
    let dir = run::private_dir(&std::env::temp_dir(), fresh_names("-test"))
        .expect("the test should make its directory");
    let program = checked("program", source).expect("the test's program should check clean");
    let exe = dir.join("program");
    build(
        "program",
        source,
        &program,
        &BUILDS[0].1,
        &crate::link::test_runtime(crate::Allocator::Mimalloc),
        &exe,
    );
    let stdin = dir.join("stdin.txt");
    fs::write(&stdin, "").expect("the test should write the stdin");
    let run = run(&exe, &stdin, &dir, LIMIT);
    drop(fs::remove_dir_all(&dir));
    assert_eq!(run.exit, Exit::Code(0), "the program should exit 0");
    run.stdout
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use std::collections::BTreeMap;
    use std::fmt::Write as _;
    use std::ops::Range;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::process::ExitStatusExt;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Output};
    use std::time::{Duration, Instant};
    use std::{env, fs};

    use super::dbg_location;
    use super::judge_let_struct;
    use super::{
        Answer, BUILDS, Exit, FORCE, FORCED_ORDER_ERROR, Force, Known, LIMIT, OptLevel, Property,
        Run, backend_with_linker, build, builds, checked, control_of, error_starts, is_marked,
        judge, judge_bounds, judge_builds, judge_edit, judge_join_order, judge_known, judge_marked,
        judge_mistakes, judge_pair, judge_source, program, program_in, run, select_linker,
    };
    use crate::diagnostic::Severity;
    use crate::fresh_names;
    use crate::generate::coverage::FUZZ_SEEDS;
    use crate::generate::coverage::{SEARCH_SEEDS, item_text, search_seeds};
    use crate::generate::{
        BoundSite, Generated, Kind, MAIN_ARGS_GATE, Mistake, coverage, generate,
    };
    use crate::link::test_runtime;
    use crate::{Allocator, Backend, Sanitizer};

    /// A directory of the test's own, removed when dropped.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Scratch {
            Scratch(
                run::private_dir(&env::temp_dir(), fresh_names("-test"))
                    .expect("the test should make its directory"),
            )
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            drop(fs::remove_dir_all(&self.0));
        }
    }

    /// The five builds of `source`, each run with `stdin` for at most `limit`.
    fn runs_of(source: &str, stdin: &str, limit: Duration) -> [Run; 5] {
        let scratch = Scratch::new();
        let program = checked("program", source).expect("the test's program should check clean");
        let stdin_path = scratch.0.join("stdin.txt");
        fs::write(&stdin_path, stdin).expect("the test should write the stdin");
        builds(
            "program",
            source,
            &program,
            &test_runtime(Allocator::Mimalloc),
            &scratch.0,
            &stdin_path,
            limit,
        )
    }

    fn exits(runs: &[Run; 5]) -> [Exit; 5] {
        runs.each_ref().map(|run| run.exit)
    }

    #[test]
    fn every_generated_program_should_check_a_let_struct_across_calls() {
        // GIVEN generated programs whose `main` does not call `shapes`
        let candidates: Vec<_> = (0u64..64)
            .map(|n| generate(&coverage::seed(n)))
            .filter(|g| !g.program.contains("    shapes()\n"))
            .collect();
        assert!(!candidates.is_empty(), "some seed should skip shapes");
        // THEN each binds an immutable struct and emits before/after check markers
        for g in &candidates {
            let expected_pairs = if g.program.contains("KeepBox(") { 4 } else { 1 };
            for n in 0..expected_pairs {
                assert!(
                    g.program.contains(&format!("@b{n} "))
                        && g.program.contains(&format!("@a{n} ")),
                    "expected @b{n}/@a{n} markers in:\n{}",
                    g.program
                );
            }
        }
        // AND the first seed that does not panic exits 0, prints `@b0`, and passes the check at O0
        // (an earlier seed may panic with `Exit::Code(101)`, for example on integer overflow)
        let mut saw_zero = false;
        for g in &candidates {
            let run = o0_run(g);
            assert!(
                matches!(run.exit, Exit::Code(0 | 101)),
                "unexpected exit {:?} for:\n{}",
                run.exit,
                g.program
            );
            let exit = run.exit;
            let stdout = String::from_utf8_lossy(&run.stdout).into_owned();
            judge_let_struct(&[run]).expect("let struct bytes should stay identical across calls");
            if exit == Exit::Code(0) {
                assert!(
                    stdout.contains("@b0 "),
                    "stdout missing @b0:\n{stdout}\nprogram:\n{}",
                    g.program
                );
                saw_zero = true;
                break;
            }
        }
        assert!(saw_zero, "some seed skipping shapes should exit 0");
    }

    #[test]
    fn judge_let_struct_should_reject_a_changed_or_missing_pair() {
        let changed = ran(0, "@b0 KeepBox(a: 7)\n@a0 KeepBox(a: 8)\n", "");
        assert_eq!(
            judge_let_struct(&[changed]).unwrap_err().property,
            Property::Answer
        );
        let missing = ran(0, "@b0 KeepBox(a: 7)\n", "");
        assert_eq!(
            judge_let_struct(&[missing]).unwrap_err().property,
            Property::Answer
        );
        let ok = ran(0, "@b0 KeepBox(a: 7)\n@a0 KeepBox(a: 7)\n", "");
        assert!(judge_let_struct(&[ok]).is_ok());
    }

    #[test]
    fn judge_let_struct_should_reject_empty_output_on_exit_zero() {
        // GIVEN an exit-0 run that printed no `@b`/`@a` pairs
        let empty = ran(0, "hello\n", "");
        // WHEN checked
        // THEN it fails because no immutability pair ran
        assert_eq!(
            judge_let_struct(&[empty]).unwrap_err().property,
            Property::Answer
        );
    }

    #[test]
    fn judge_let_struct_should_allow_in_flight_pair_on_nonzero_exit() {
        // GIVEN a non-zero exit run that panicked mid-call with one trailing `@b`
        let panic_open = ran(101, "@b0 A\n", "sisu: panic at x.sisu:1:1: boom\n");
        assert!(judge_let_struct(&[panic_open]).is_ok());
        // GIVEN a non-zero exit run that panicked before any `@b` line
        let panic_empty = ran(101, "", "sisu: panic at x.sisu:1:1: boom\n");
        assert!(judge_let_struct(&[panic_empty]).is_ok());
        // GIVEN a non-zero exit run with a mismatched completed pair before the panic
        let panic_bad = ran(
            101,
            "@b0 A\n@a0 B\n@b1 A\n",
            "sisu: panic at x.sisu:1:1: boom\n",
        );
        assert_eq!(
            judge_let_struct(&[panic_bad]).unwrap_err().property,
            Property::Answer
        );
        // GIVEN a non-zero exit run with two unclosed `@b` lines
        let panic_two_open = ran(101, "@b0 A\n@b1 A\n", "sisu: panic at x.sisu:1:1: boom\n");
        assert_eq!(
            judge_let_struct(&[panic_two_open]).unwrap_err().property,
            Property::Answer
        );
        // GIVEN repeated IDs where the first pair changed and the second matched
        let repeated_bad = ran(0, "@b0 A\n@a0 B\n@b0 A\n@a0 A\n", "");
        assert_eq!(
            judge_let_struct(&[repeated_bad]).unwrap_err().property,
            Property::Answer
        );
        // GIVEN valid repeated ID pairs
        let repeated_ok = ran(0, "@b0 A\n@a0 A\n@b0 A\n@a0 A\n", "");
        assert!(judge_let_struct(&[repeated_ok]).is_ok());
        // GIVEN interleaved pairs
        let interleaved = ran(0, "@b0 A\n@b1 A\n@a1 A\n@a0 A\n", "");
        assert_eq!(
            judge_let_struct(&[interleaved]).unwrap_err().property,
            Property::Answer
        );
        // GIVEN a stray `@a` before `@b`
        let stray = ran(0, "@a0 A\n@b0 A\n", "");
        assert_eq!(
            judge_let_struct(&[stray]).unwrap_err().property,
            Property::Answer
        );
    }

    #[test]
    fn generated_program_with_structs_should_bind_generated_keep_and_wrap_calls() {
        // GIVEN a seed declaring `struct S0` with at least one field and a generated call in `main`
        let g = (0u64..128)
            .map(|n| generate(&coverage::seed(n)))
            .find(|g| {
                let main = item_text(&g.program, "fn main(").unwrap_or_default();
                let s0_has_field = item_text(&g.program, "struct S0").is_some_and(|s| {
                    s.lines()
                        .skip(1)
                        .any(|line| line.trim_start().starts_with('g') && line.contains(": "))
                });
                s0_has_field && (main.contains("\n    print(f") || main.contains("\n    f"))
            })
            .expect("some seed should declare struct S0 with fields and call a generated function");
        let main = item_text(&g.program, "fn main(").expect("program should have main");
        // THEN `keep` binds a generated struct (not `KeepBox`) before generated calls
        let keep_at = main
            .find("    let keep = ")
            .expect("main should bind `let keep`");
        let keep_line = main[keep_at..]
            .lines()
            .next()
            .expect("keep binding line should exist");
        assert!(
            !keep_line.contains("KeepBox("),
            "expected generated struct for `keep`, got `{keep_line}` in:\n{main}"
        );
        let call_at = main
            .find("\n    print(f")
            .or_else(|| main.find("\n    f"))
            .expect("main should call a generated function");
        assert!(
            keep_at < call_at,
            "`let keep` should appear before generated calls in:\n{main}"
        );
        // AND at least one generated call in `main` is wrapped with `@b<n>`/`@a<n>`
        let lines: Vec<&str> = main.lines().collect();
        let wraps_call = lines.iter().enumerate().any(|(i, line)| {
            let trimmed = line.trim_start();
            let Some(id) = trimmed
                .strip_prefix("print(\"@b")
                .and_then(|rest| rest.split_once(' ').map(|(id, _)| id))
            else {
                return false;
            };
            let end_prefix = format!("print(\"@a{id} ");
            let Some(end) = lines[i + 1..]
                .iter()
                .position(|l| l.trim_start().starts_with(&end_prefix))
            else {
                return false;
            };
            let body = lines[i + 1..i + 1 + end].join("\n");
            !body.is_empty()
                && !body.contains("keep_id(")
                && !body.contains("keep_any(")
                && !body.contains("keep_bump(")
                && !body.contains("keep_copy.bump(")
                && !body.contains("shapes()")
        });
        assert!(
            wraps_call,
            "expected a generated call wrapped with @b/@a in:\n{main}"
        );
    }

    #[test]
    fn a_clean_program_should_pass() {
        let runs = runs_of("fn main() {\n    print(\"hi\")\n}\n", "", LIMIT);
        assert_eq!(exits(&runs), [Exit::Code(0); 5]);
        for run in &runs {
            assert_eq!(run.stdout, b"hi\n");
            assert_eq!(run.stderr, b"");
        }
        judge_builds(&runs).expect("a clean program should pass the exit check");
    }

    #[test]
    fn a_panic_should_pass_when_every_build_agrees() {
        let runs = runs_of("fn main() {\n    panic(\"x\")\n}\n", "", LIMIT);
        assert_eq!(exits(&runs), [Exit::Code(101); 5]);
        judge_builds(&runs).expect("a panic in every build should pass the exit check");
    }

    /// Review Focus 2: the overflow's value is never used, and `-O2` must keep its panic.
    #[test]
    fn unused_overflow_should_panic_in_every_build() {
        let source =
            "fn f(a: i64) -> i64 {\n    a * a\n}\n\nfn main() {\n    let _ = f(4_000_000_000)\n}\n";
        let runs = runs_of(source, "", LIMIT);
        assert_eq!(exits(&runs), [Exit::Code(101); 5]);
        judge_builds(&runs).expect("every build should panic the same way");
    }

    /// Review Focus 4: `read_line` past the end of the stdin is `None` in every build.
    #[test]
    fn stdin_past_its_end_should_agree_in_every_build() {
        let line = "    print(read_line() ?? \"none\")\n";
        let source = format!("fn main() {{\n{}}}\n", line.repeat(3));
        let runs = runs_of(&source, "a\n", LIMIT);
        assert_eq!(exits(&runs), [Exit::Code(0); 5]);
        for run in &runs {
            assert_eq!(run.stdout, b"a\nnone\nnone\n");
        }
        judge_builds(&runs).expect("every build should read the same");
    }

    /// Review Focus 5: an output of 20,000 lines (about 109 KB) is compared whole, and a difference
    /// in the last byte still counts.
    #[test]
    fn large_output_should_be_compared_exactly() {
        let source = "fn main() {\n    let mut i = 0\n    while i < 20_000 {\n        print(i)\n        i += 1\n    }\n}\n";
        let mut runs = runs_of(source, "", LIMIT);
        assert_eq!(exits(&runs), [Exit::Code(0); 5]);
        for run in &runs {
            let text = String::from_utf8_lossy(&run.stdout);
            assert_eq!(text.lines().count(), 20_000);
            assert_eq!(text.lines().last(), Some("19999"));
        }
        judge_builds(&runs).expect("every build should print the same");
        let last = runs[2].stdout.len() - 2;
        runs[2].stdout[last] = b'8';
        let failure = judge_builds(&runs).expect_err("the last digit differs");
        assert_eq!(failure.property, Property::Exit);
    }

    #[test]
    fn a_hang_should_fail_the_exit_check() {
        let source = "fn main() {\n    while true {\n    }\n}\n";
        let scratch = Scratch::new();
        let program = checked("program", source).expect("the test's program should check clean");
        let exe = scratch.0.join("program");
        build(
            "program",
            source,
            &program,
            &BUILDS[0].1,
            &test_runtime(Allocator::Mimalloc),
            &exe,
        );
        let stdin = scratch.0.join("stdin.txt");
        fs::write(&stdin, "").expect("the test should write the stdin");
        let hung = run(&exe, &stdin, &scratch.0, Duration::from_millis(200));
        assert_eq!(hung.exit, Exit::TimedOut);
        let failure = judge_builds(&[hung, clean(), clean(), clean(), clean()])
            .expect_err("a hang should fail");
        assert_eq!(failure.property, Property::Exit);
    }

    /// A run past its limit is killed and reaped: no zombie is left behind.
    #[test]
    fn a_timed_out_child_is_reaped() {
        let scratch = Scratch::new();
        let exe = scratch.0.join("hang.sh");
        // Left alive, the script ends by writing `done`: a child that was not killed shows.
        let done = scratch.0.join("done");
        let script = format!("#!/bin/sh\necho $$\nsleep 10\ntouch '{}'\n", done.display());
        fs::write(&exe, script).expect("the test should write it");
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o700))
            .expect("the test should make the script executable");
        let stdin = scratch.0.join("stdin.txt");
        fs::write(&stdin, "").expect("the test should write the stdin");
        let mut hung = run(&exe, &stdin, &scratch.0, Duration::from_millis(200));
        if hung.stdout.is_empty() {
            // A loaded machine can take longer than 200 ms to start `sh`: one more, longer try.
            hung = run(&exe, &stdin, &scratch.0, Duration::from_secs(2));
        }
        assert_eq!(hung.exit, Exit::TimedOut);
        let pid = String::from_utf8_lossy(&hung.stdout).trim().to_string();
        assert!(
            !pid.is_empty(),
            "the script should print its PID before it is killed"
        );
        // `kill -0` succeeds on a zombie, so it fails only once the child is reaped.
        let alive = Command::new("sh")
            .args(["-c", &format!("kill -0 {pid} 2>/dev/null")])
            .status()
            .expect("sh should run");
        assert!(!alive.success(), "process {pid} should be gone");
        assert!(!done.exists(), "process {pid} should have been killed");
    }

    /// A run that exits 0 and prints `1`.
    fn clean() -> Run {
        Run {
            exit: Exit::Code(0),
            stdout: b"1\n".to_vec(),
            stderr: Vec::new(),
        }
    }

    /// A change to five runs.
    type Change = fn(&mut [Run; 5]);

    #[test]
    fn judge_builds_should_reject_any_difference() {
        assert_eq!(BUILDS[4].1.takes, crate::mir::Takes::Off);
        assert_eq!(BUILDS[4].0, "--no-take");
        judge_builds(&[clean(), clean(), clean(), clean(), clean()])
            .expect("equal clean runs should pass");
        // Each case differs from five clean runs in one thing: one field of one run, or the exit
        // of all five, so only the exit rule can catch it.
        let cases: [(&str, Change); 6] = [
            ("exit", |runs| runs[1].exit = Exit::Code(101)),
            ("stdout", |runs| runs[2].stdout = b"2\n".to_vec()),
            ("stderr", |runs| runs[1].stderr = b"x\n".to_vec()),
            ("no-take", |runs| runs[4].stdout = b"2\n".to_vec()),
            ("count fault", |runs| {
                for run in runs {
                    run.exit = Exit::Code(102);
                }
            }),
            ("segfault", |runs| {
                for run in runs {
                    run.exit = Exit::Signal(11);
                }
            }),
        ];
        for (case, change) in cases {
            let mut runs = [clean(), clean(), clean(), clean(), clean()];
            change(&mut runs);
            let failure = judge_builds(&runs).expect_err(case);
            assert_eq!(failure.property, Property::Exit, "{case}");
        }
    }

    /// A split build that prints or exits otherwise than the other four fails the exit check and
    /// is named: the comparison reaches the fourth build.
    #[test]
    fn judge_builds_should_catch_a_split_build_that_differs() {
        let cases: [(&str, Change); 2] = [
            ("stdout", |runs| runs[3].stdout = b"2\n".to_vec()),
            ("exit", |runs| runs[3].exit = Exit::Code(101)),
        ];
        for (case, change) in cases {
            let mut runs = [clean(), clean(), clean(), clean(), clean()];
            change(&mut runs);
            let failure = judge_builds(&runs).expect_err(case);
            assert_eq!(failure.property, Property::Exit, "{case}");
            assert!(
                failure.detail.contains("-O2 --codegen-units 4"),
                "{case}: {}",
                failure.detail
            );
        }
    }

    /// Either copy failing to check fails the clean check, before anything is built.
    #[test]
    fn a_rejected_program_should_fail_the_clean_check() {
        let clean = "fn main() {\n    print(1)\n}\n";
        let rejected = "fn main() {\n    print(x)\n}\n";
        for (program, rewritten) in [(rejected, clean), (clean, rejected)] {
            let g = Generated {
                program: program.to_string(),
                rewritten: rewritten.to_string(),
                stdin: String::new(),
                known: Vec::new(),
                expected: Vec::new(),
                bound_sites: Vec::new(),
                mistakes: Vec::new(),
                cost: 0,
                plain: String::new(),
                made: Vec::new(),
                leaving_if_depth: 0,
                mut_lens: Vec::new(),
            };
            let scratch = Scratch::new();
            let (failure, builds) = judge(&g, &test_runtime(Allocator::Mimalloc), &scratch.0)
                .expect_err("an unknown name should fail");
            assert_eq!(
                (failure.property, builds.as_str()),
                (Property::Clean, ""),
                "{rewritten}"
            );
        }
    }

    /// The program has no error, so only its W0010 can fail the clean check.
    #[test]
    fn checked_should_fail_the_clean_check_when_a_function_calls_itself_on_every_path() {
        let Err(failure) = checked("program", "fn _f() {\n    _f()\n}\nfn main() {}\n") else {
            panic!("a function that calls itself on every path should fail");
        };
        assert_eq!(failure.property, Property::Clean);
    }

    /// The program has no error, so only its W0011 can fail the clean check.
    #[test]
    fn checked_should_fail_the_clean_check_when_a_loop_condition_never_changes() {
        let source = "fn _f(n: i64) {\n    while n > 0 { print(n) }\n}\nfn main() {}\n";
        let Err(failure) = checked("program", source) else {
            panic!("a loop whose condition never changes should fail");
        };
        assert_eq!(failure.property, Property::Clean);
    }

    /// Uses `TERM` (15) instead of a core-dumping signal like `SEGV`. Host crash handlers such as
    /// `apport` then do not stall the test under heavy instrumented runs.
    #[test]
    fn run_should_report_the_signal_number_of_a_terminated_child() {
        let scratch = Scratch::new();
        let exe = scratch.0.join("term.sh");
        fs::write(&exe, "#!/bin/sh\nkill -TERM $$\n").expect("the test should write the script");
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o700))
            .expect("the test should make the script executable");
        let stdin = scratch.0.join("stdin.txt");
        fs::write(&stdin, "").expect("the test should write the stdin");
        assert_eq!(run(&exe, &stdin, &scratch.0, LIMIT).exit, Exit::Signal(15));
    }

    /// A run that exits with `code` and prints `stdout` and `stderr`.
    fn ran(code: i32, stdout: &str, stderr: &str) -> Run {
        Run {
            exit: Exit::Code(code),
            stdout: stdout.as_bytes().to_vec(),
            stderr: stderr.as_bytes().to_vec(),
        }
    }

    /// The property `judge_pair` finds broken, if any.
    fn pair(program: &Run, rewritten: &Run) -> Option<Property> {
        judge_pair(program, rewritten).err().map(|f| f.property)
    }

    /// Review Focus 3: the copies' panics are at different places, with the same message,
    /// after a line the program printed to stderr.
    #[test]
    fn pair_should_ignore_panic_locations() {
        let program = ran(
            101,
            "1\n",
            "e\nsisu: panic at input.sisu:3:5: integer overflow\n",
        );
        let rewritten = ran(
            101,
            "1\n",
            "e\nsisu: panic at input.sisu:17:19: integer overflow\n",
        );
        assert_eq!(pair(&program, &rewritten), None);
    }

    /// The rewrite check: the line of a `dbg` loses its `<file>:<line>:<col>: `, in every line and
    /// in both files; its text and its value still compare.
    #[test]
    fn pair_should_ignore_dbg_locations_and_compare_the_rest() {
        let at = |file: &str, place: &str, text: &str| {
            format!("{file}.sisu:{place}: {text} = 1\nplain\n")
        };
        let program = ran(
            0,
            "",
            &(at("program", "3:5", "f(x)") + &at("program", "4:9", "y")),
        );
        let moved = ran(
            0,
            "",
            &(at("rewritten", "13:25", "f(x)") + &at("rewritten", "9:1", "y")),
        );
        assert_eq!(pair(&program, &moved), None);
        let text = ran(
            0,
            "",
            &(at("rewritten", "13:25", "g(x)") + &at("rewritten", "9:1", "y")),
        );
        assert_eq!(
            pair(&program, &text),
            Some(Property::Rewrite),
            "the source text of a `dbg`"
        );
        let value = ran(
            0,
            "",
            &(at("rewritten", "13:25", "f(x)") + &at("rewritten", "9:1", "y"))
                .replace("= 1", "= 2"),
        );
        assert_eq!(
            pair(&program, &value),
            Some(Property::Rewrite),
            "the value of a `dbg`"
        );
    }

    /// A line is a `dbg` line only when it starts with a `.sisu` file name, a line and a column,
    /// and `: `. Any other line compares as written, an `eprint` of the same shape included.
    #[test]
    fn dbg_location_should_take_only_the_prefix_of_a_dbg_line() {
        for (line, length) in [
            ("program.sisu:3:5: f(x) = 1", 18),
            ("a.sisu:10:200: x = 1\n", 15),
            ("program.sisu:3:5 f(x) = 1", 0),
            ("program.sisu:3: f(x) = 1", 0),
            ("program.sisu::5: f(x) = 1", 0),
            ("program.sisu:3:: f(x) = 1", 0),
            ("a b.sisu:3:5: x = 1", 0),
            ("sisu: panic at program.sisu:3:5: overflow", 0),
            ("plain", 0),
            ("", 0),
            ("program.sisu:3", 0),
            ("a.sisu:", 0),
            ("x.sisu:3:", 0),
            ("x.sisu:3:5", 0),
            ("x.sisu:3:5:", 0),
            ("x.sisu:3:5: ", 12),
        ] {
            assert_eq!(dbg_location(line.as_bytes()), length, "{line:?}");
        }
    }

    #[test]
    fn pair_should_reject_a_different_panic_message() {
        let program = ran(101, "", "sisu: panic at input.sisu:3:5: integer overflow\n");
        let rewritten = ran(101, "", "sisu: panic at input.sisu:3:5: division by zero\n");
        assert_eq!(pair(&program, &rewritten), Some(Property::Rewrite));
    }

    /// Only a panic's own line loses its location: an `eprint` of the same text, or a line
    /// before the last, compares as written.
    #[test]
    fn pair_should_compare_ordinary_stderr_exactly() {
        let at = |place: &str| format!("sisu: panic at input.sisu:{place}: hello\n");
        let printed = (ran(0, "", &at("3:5")), ran(0, "", &at("7:9")));
        assert_eq!(pair(&printed.0, &printed.1), Some(Property::Rewrite));
        let panic = "sisu: panic at input.sisu:9:1: integer overflow\n";
        let earlier = (
            ran(101, "", &(at("3:5") + panic)),
            ran(101, "", &(at("7:9") + panic)),
        );
        assert_eq!(pair(&earlier.0, &earlier.1), Some(Property::Rewrite));
    }

    #[test]
    fn pair_should_reject_different_stdout() {
        assert_eq!(
            pair(&ran(0, "1\n", ""), &ran(0, "2\n", "")),
            Some(Property::Rewrite)
        );
    }

    #[test]
    fn pair_should_reject_a_different_exit() {
        let panic = "sisu: panic at input.sisu:3:5: integer overflow\n";
        assert_eq!(
            pair(&ran(0, "", panic), &ran(101, "", panic)),
            Some(Property::Rewrite)
        );
    }

    fn value(marker: &str, value: &str) -> Known {
        Known {
            marker: marker.to_string(),
            answer: Answer::Value(value.to_string()),
        }
    }

    fn panics(marker: &str, message: &'static str) -> Known {
        Known {
            marker: marker.to_string(),
            answer: Answer::Panic(message),
        }
    }

    /// The property `judge_known` finds broken, if any.
    fn known(run: &Run, known: &[Known]) -> Option<Property> {
        judge_known(run, known).err().map(|f| f.property)
    }

    #[test]
    fn known_value_should_pass_only_when_it_matches() {
        let site = [value("k0", "42")];
        assert_eq!(known(&ran(0, "@k0 42\n", ""), &site), None);
        assert_eq!(
            known(&ran(0, "@k0 41\n", ""), &site),
            Some(Property::Answer)
        );
    }

    const OVERFLOW: &str = "sisu: panic at input.sisu:9:5: integer overflow\n";

    #[test]
    fn known_panic_should_pass_only_with_its_message_on_the_last_line() {
        let site = [panics("k0", "integer overflow")];
        let stderr = format!("x\n{OVERFLOW}");
        assert_eq!(known(&ran(101, "@k0 panics\n", &stderr), &site), None);
        let divided = "sisu: panic at input.sisu:9:5: division by zero\n";
        assert_eq!(
            known(&ran(101, "@k0 panics\n", divided), &site),
            Some(Property::Answer)
        );
        assert_eq!(
            known(&ran(0, "@k0 panics\n", ""), &site),
            Some(Property::Answer)
        );
    }

    /// A panic before a value site's line cannot hide a wrong or missing value.
    #[test]
    fn missing_known_value_should_fail() {
        let site = [value("k0", "42")];
        assert_eq!(known(&ran(0, "", ""), &site), Some(Property::Answer));
        assert_eq!(
            known(&ran(101, "", OVERFLOW), &site),
            Some(Property::Answer)
        );
    }

    /// A panic site not reached was cut off by an earlier panic.
    #[test]
    fn unreached_panic_site_should_need_a_panic() {
        let site = [panics("k0", "integer overflow")];
        assert_eq!(known(&ran(101, "1\n", OVERFLOW), &site), None);
        assert_eq!(known(&ran(0, "1\n", ""), &site), Some(Property::Answer));
        assert_eq!(known(&ran(101, "@k0 panics\n", OVERFLOW), &site), None);
        assert_eq!(
            known(&ran(0, "@k0 panics\n", ""), &site),
            Some(Property::Answer)
        );
    }

    /// The program's own output may print `@` (`char(64)`): a value site's line is found by
    /// its place, the first lines, and its exact text, so no other line is read as one.
    #[test]
    fn other_at_lines_should_be_ignored() {
        let sites = [value("k0", "42"), value("k1", "7")];
        let stdout = "@k0 42\n@k1 7\n@\n@k0 41\n@k1\n";
        assert_eq!(known(&ran(0, stdout, ""), &sites), None);
        assert_eq!(
            known(&ran(0, "@\n@k0 42\n@k1 7\n", ""), &sites),
            Some(Property::Answer)
        );
    }

    /// What `judge_marked` says of builds that all print `stdout`, when `shapes` should print
    /// `expected`: the failed property, if any, and the failure's text.
    fn marked(stdout: &str, expected: &[&str]) -> (Option<Property>, String) {
        let expected: Vec<String> = expected.iter().map(ToString::to_string).collect();
        let runs = [ran(0, stdout, ""), ran(0, stdout, ""), ran(0, stdout, "")];
        judge_marked(&runs, &expected)
            .map_or_else(|f| (Some(f.property), f.detail), |()| (None, String::new()))
    }

    const LIST: [&str; 3] = ["@d0 Q0.r1", "@d1 N0.r1", "@d1 Q0.r1"];

    #[test]
    fn judge_marked_should_pass_when_stdout_prints_the_whole_list() {
        assert_eq!(marked("@d0 Q0.r1\n@d1 N0.r1\n@d1 Q0.r1\n", &LIST).0, None);
    }

    /// `main` can return or panic before `shapes`, and then no marked line prints.
    #[test]
    fn judge_marked_should_pass_when_stdout_prints_no_marked_line() {
        assert_eq!(marked("", &LIST).0, None);
        assert_eq!(marked("@k0 7\nplain\n", &LIST).0, None);
    }

    /// A marked line is `@d`, digits and a space: another line that starts with `@d` is not one.
    #[test]
    fn judge_marked_should_not_read_a_line_without_digits_and_a_space_as_marked() {
        for line in ["@dx 1", "@d", "@d 1", "@d1", "@d1x 1", "d0 1"] {
            assert_eq!(marked(&format!("{line}\n"), &[]).0, None, "{line}");
        }
        assert_eq!(marked("@d0 x\n", &[]).0, Some(Property::Answer));
    }

    /// A panic inside `shapes` stops it after some marked lines.
    #[test]
    fn judge_marked_should_pass_when_stdout_prints_a_prefix_of_the_list() {
        assert_eq!(marked("@d0 Q0.r1\n@d1 N0.r1\n", &LIST).0, None);
    }

    #[test]
    fn judge_marked_should_fail_when_a_value_is_wrong() {
        let (property, detail) = marked("@d0 Q0.r1\n@d1 Q0.r1\n", &LIST);
        assert_eq!(property, Some(Property::Answer));
        // The first line that differs is the second, where `N0.r1` was the value to print.
        assert!(
            detail.contains("`@d1 N0.r1`") && detail.contains("`@d1 Q0.r1`"),
            "{detail}"
        );
        assert!(detail.contains("marked line 2"), "{detail}");
    }

    #[test]
    fn judge_marked_should_fail_when_two_lines_are_out_of_order() {
        let (property, detail) = marked("@d1 N0.r1\n@d0 Q0.r1\n@d1 Q0.r1\n", &LIST);
        assert_eq!(property, Some(Property::Answer));
        assert!(detail.contains("marked line 1"), "{detail}");
    }

    #[test]
    fn judge_marked_should_fail_when_a_line_is_extra() {
        let (property, detail) = marked("@d0 Q0.r1\n@d1 N0.r1\n@d1 Q0.r1\n@d2 Q0.r1\n", &LIST);
        assert_eq!(property, Some(Property::Answer));
        assert!(
            detail.contains("`@d2 Q0.r1`") && detail.contains("prints only 3 marked lines"),
            "{detail}"
        );
    }

    /// The build that differs is the last one, `--rc-checks`: each build is judged, not the
    /// first.
    #[test]
    fn judge_marked_should_read_every_build() {
        let expected: Vec<String> = LIST.iter().map(ToString::to_string).collect();
        let right = "@d0 Q0.r1\n";
        let runs = [
            ran(0, right, ""),
            ran(0, right, ""),
            ran(0, "@d0 N0.r1\n", ""),
        ];
        let failure =
            judge_marked(&runs, &expected).expect_err("the third build prints a wrong line");
        assert!(failure.detail.contains("--rc-checks"), "{}", failure.detail);
    }

    /// Whether a line of `text` holds a marked statement and `part`.
    fn marks(text: &str, part: &str) -> bool {
        text.lines()
            .any(|line| line.contains("\"@d") && line.contains(part))
    }

    /// Whether a method of an interface, as `Requirement::method` writes it with a result `i64`
    /// or `string`, is in `body`.
    fn has_method(body: &str) -> bool {
        body.contains("-> i64 { ") || body.contains("-> string { ")
    }

    /// The dispatches of a call of a requirement that a program may hold, each a neighbour of
    /// #203: the call must reach the method of its own type.
    const DISPATCHES: [&str; 9] = [
        "a direct call on `Q<k>` and on `N<k>`",
        "a call through `via<k>` with `Q<k>`, `N<k>` and `R<k>`",
        "a requirement inherited from an earlier interface",
        "a result `T` picked by the expected type, `i64` and `string`",
        "`both` with two interfaces in one bound",
        "`pick<k>` with a bounded associated type",
        "a conformance in an `extend` block",
        "a conformance in the declaration list",
        "a `mut` parameter written back",
    ];

    /// Whether `g` holds the dispatch `row` of `DISPATCHES`, as its text shows.
    fn holds(row: &str, g: &Generated) -> bool {
        let program = g.program.as_str();
        let shapes = item_text(program, "fn shapes()").unwrap_or_default();
        // The most interfaces a program declares is three.
        let interfaces = 0..3;
        let conformances = |keyword: &str| {
            (program.lines())
                .filter(|line| line.starts_with(keyword) && line.contains(": I"))
                .filter_map(|line| item_text(program, line))
                .any(has_method)
        };
        match row {
            "a direct call on `Q<k>` and on `N<k>`" => marks(shapes, "{q") && marks(shapes, "{n"),
            "a call through `via<k>` with `Q<k>`, `N<k>` and `R<k>`" => {
                let mut runs = BTreeMap::new();
                for line in &g.expected {
                    *runs.entry(line.split(' ').next()).or_insert(0) += 1;
                }
                runs.values().any(|&n| n >= 3)
            }
            "a requirement inherited from an earlier interface" => {
                interfaces.into_iter().any(|k| {
                    let header = item_text(program, &format!("interface I{k}"))
                        .and_then(|text| text.lines().next())
                        .unwrap_or_default();
                    let Some((_, list)) = header.trim_end_matches(" {").split_once(": ") else {
                        return false;
                    };
                    let via = item_text(program, &format!("fn via{k}<")).unwrap_or_default();
                    list.split(", ").any(|inherited| {
                        let name = inherited.split('<').next().unwrap_or_default();
                        let body =
                            item_text(program, &format!("interface {name}")).unwrap_or_default();
                        (body.lines())
                            .filter_map(|line| line.trim().strip_prefix("fn "))
                            .filter_map(|line| line.split('(').next())
                            .any(|requirement| marks(via, &format!("x.{requirement}(")))
                    })
                })
            }
            "a result `T` picked by the expected type, `i64` and `string`" => {
                let mut types: BTreeMap<&str, Vec<&str>> = BTreeMap::default();
                let lets = shapes
                    .lines()
                    .filter_map(|l| l.trim().strip_prefix("let d"));
                for (ty, call) in lets
                    .filter_map(|line| line.split_once(": "))
                    .filter_map(|(_, rest)| rest.split_once(" = "))
                {
                    types
                        .entry(call.split('(').next().unwrap_or_default())
                        .or_default()
                        .push(ty);
                }
                types
                    .values()
                    .any(|types| types.contains(&"i64") && types.contains(&"string"))
            }
            "`both` with two interfaces in one bound" => {
                item_text(program, "fn both<").is_some_and(|body| marks(body, ""))
            }
            "`pick<k>` with a bounded associated type" => interfaces.into_iter().any(|k| {
                item_text(program, &format!("fn pick{k}<")).is_some_and(|body| marks(body, ""))
            }),
            "a conformance in an `extend` block" => {
                ["extend Q", "extend N"].into_iter().any(conformances)
            }
            "a conformance in the declaration list" => {
                ["class Q", "enum N"].into_iter().any(conformances)
            }
            "a `mut` parameter written back" => {
                let in_a_body =
                    |header: String| item_text(program, &header).is_some_and(writes_back);
                writes_back(shapes)
                    || interfaces.clone().any(|k| in_a_body(format!("fn via{k}<")))
                    || in_a_body("fn both<".to_string())
                    || interfaces
                        .into_iter()
                        .any(|k| in_a_body(format!("fn pick{k}<")))
            }
            _ => unreachable!("{row} should be one of `DISPATCHES`"),
        }
    }

    /// Whether a line of `text` is `print("@d<n> {m<n>}")`: a call printed the place that it
    /// passed to a `mut` parameter.
    fn writes_back(text: &str) -> bool {
        text.lines().any(|line| {
            (line.trim().strip_prefix("print(\"@d")).is_some_and(|rest| {
                rest.split_once(' ')
                    .is_some_and(|(n, rest)| rest == format!("{{m{n}}}\")"))
            })
        })
    }

    /// Whether the text of `g` shows that its O0 run reaches every marked line of `shapes`: its
    /// `main` ends with the call of `shapes`, has no `return`, and the program has no panic site.
    fn reaches_shapes(g: &Generated) -> bool {
        let main = item_text(&g.program, "fn main(").unwrap_or_default();
        let mut lines = main.lines().rev();
        let close = lines.next() == Some("}");
        let after = lines.next().is_some_and(|l| {
            l.strip_prefix("    print(\"@a")
                .and_then(|r| r.strip_suffix(" {keep}\")"))
                .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
        });
        let call = lines.next() == Some("    shapes()");
        close && after && call && !main.contains("return") && panic_sites(g) == 0
    }

    /// The program of the first seed that holds `row` and whose text shows that it reaches
    /// every marked line of `shapes`, and the O0 run of it: the seed's `Generated`, and that run.
    /// The search reads the seeds up to `SEARCH_SEEDS`. A run that prints less than the expected
    /// lines, or that crashes, fails here, with the name of the row.
    fn dispatch_of(row: &str) -> (Generated, Run) {
        let mut found = None;
        search_seeds(0, |n| {
            let g = generate(&seed(n));
            if holds(row, &g) && reaches_shapes(&g) {
                let run = o0_run(&g);
                // The text cannot show a panic before `shapes` on an overflow or an index
                // (the exit check), so a run that exits 101 is skipped. Any other exit, such as a
                // signal, is the bug that this test guards (#203): the count below reports it.
                if run.exit != Exit::Code(101) {
                    found = Some((n, g, run));
                }
            }
            found.is_some()
        });
        let (at, g, run) = found.unwrap_or_else(|| {
            panic!("some seed of the first {SEARCH_SEEDS} should hold {row} and run to `shapes`")
        });
        let printed = String::from_utf8_lossy(&run.stdout)
            .lines()
            .filter(|line| is_marked(line))
            .count();
        assert_eq!(
            printed,
            g.expected.len(),
            "seed {at} should print every marked line of {row}"
        );
        (g, run)
    }

    /// The seed's program holds the dispatch, and its O0 run prints the expected lines, which are
    /// not none.
    fn dispatch_should_print_its_expected_lines(dispatch: &str) {
        let (g, run) = dispatch_of(dispatch);
        assert!(!g.expected.is_empty(), "{dispatch}");
        judge_marked(&[run], &g.expected)
            .unwrap_or_else(|f| panic!("{dispatch}: {}\n{}", f.detail, g.program));
    }

    #[test]
    fn a_direct_call_on_a_class_and_an_enum_should_print_each_receivers_value() {
        dispatch_should_print_its_expected_lines(DISPATCHES[0]);
    }

    #[test]
    fn a_call_through_via_should_print_the_value_of_each_argument() {
        dispatch_should_print_its_expected_lines(DISPATCHES[1]);
    }

    #[test]
    fn a_requirement_from_an_inherited_interface_should_print_the_inherited_value() {
        dispatch_should_print_its_expected_lines(DISPATCHES[2]);
    }

    #[test]
    fn a_result_picked_by_its_expected_type_should_print_that_conformances_value() {
        dispatch_should_print_its_expected_lines(DISPATCHES[3]);
    }

    #[test]
    fn a_call_through_both_should_print_the_values_of_the_class_with_both() {
        dispatch_should_print_its_expected_lines(DISPATCHES[4]);
    }

    #[test]
    fn a_call_through_pick_should_print_the_value_of_the_associated_type() {
        dispatch_should_print_its_expected_lines(DISPATCHES[5]);
    }

    #[test]
    fn a_conformance_in_an_extend_block_should_print_its_own_values() {
        dispatch_should_print_its_expected_lines(DISPATCHES[6]);
    }

    #[test]
    fn a_conformance_in_the_declaration_list_should_print_its_own_values() {
        dispatch_should_print_its_expected_lines(DISPATCHES[7]);
    }

    #[test]
    fn a_mut_write_back_should_print_the_value_of_the_method_that_dispatch_reaches() {
        dispatch_should_print_its_expected_lines(DISPATCHES[8]);
    }

    /// The codes of the diagnostics that `sisu check` gives for `source`, sorted.
    fn codes(source: &str) -> Vec<String> {
        let (_, diagnostics) = crate::front_end::checked(source);
        assert!(
            diagnostics.iter().all(|d| d.severity() != Severity::Error),
            "{source}"
        );
        let mut codes: Vec<String> = (diagnostics.iter())
            .map(|d| d.code().as_str().to_string())
            .collect();
        codes.sort();
        codes
    }

    /// GIVEN the first seed whose `shapes` holds marked statements, and whose `main` ends with the
    /// call of `shapes`
    /// WHEN a `return` is written before that call
    /// THEN the edit adds one W0001 and no error, and the run prints no marked line, so the
    /// property holds
    #[test]
    fn a_main_that_returns_before_shapes_should_print_no_marked_line() {
        let call = "    shapes()\n    print(\"@a4 {keep}\")\n}";
        let mut found = None;
        search_seeds(0, |n| {
            let mut g = generate(&seed(n));
            let main = item_text(&g.program, "fn main(").unwrap_or_default();
            if !g.expected.is_empty() && main.ends_with(call) {
                let at = (g
                    .program
                    .find(main)
                    .expect("`main` should be in the program")
                    + main.len())
                    - call.len();
                let original = g.program.clone();
                g.program.insert_str(at, "    return\n");
                let run = o0_run(&g);
                // A statement of `main` before the call can panic on an overflow or an index, as
                // the exit check allows. So a run that exits 101 is skipped. Any other exit fails
                // below.
                if run.exit != Exit::Code(101) {
                    found = Some((original, g, run));
                }
            }
            found.is_some()
        });
        let (original, g, run) =
            found.expect("some seed's `main` should end with a call of `shapes`");
        let mut expected_codes = codes(&original);
        expected_codes.push("W0001".to_string());
        expected_codes.sort();
        assert_eq!(codes(&g.program), expected_codes, "{}", g.program);
        assert_eq!(run.exit, Exit::Code(0), "`main` should return");
        assert!(
            !String::from_utf8_lossy(&run.stdout)
                .lines()
                .any(|line| line.starts_with("@d")),
            "`main` should print no marked line"
        );
        judge_marked(&[run], &g.expected).expect("a run that prints no marked line should pass");
    }

    /// `program` with the values of two methods of one requirement swapped: two methods of the
    /// same name and result type.
    fn swapped(program: &str) -> String {
        let methods: Vec<_> = (coverage::methods(program).into_iter())
            .filter(|(_, method)| method.prints())
            .collect();
        let ((a, first), (b, second)) = (methods.iter().enumerate())
            .find_map(|(at, (line, method))| {
                (methods[at + 1..].iter())
                    .find(|(_, other)| (other.name, other.result) == (method.name, method.result))
                    .map(|(other_line, other)| ((*line, method), (*other_line, other)))
            })
            .expect("the program should hold two methods of one requirement");
        let mut lines: Vec<String> = program.lines().map(str::to_string).collect();
        for (at, from, to) in [
            (a, first.value, second.value),
            (b, second.value, first.value),
        ] {
            // The value ends the body; a `mut` parameter is written before it.
            lines[at] = lines[at]
                .replace(&format!("{{ {from} }}"), &format!("{{ {to} }}"))
                .replace(&format!("; {from} }}"), &format!("; {to} }}"));
        }
        lines.join("\n") + "\n"
    }

    /// A program of the series where two methods of one requirement, on two types, swap their
    /// values: it checks clean and exits 0, as before, and only the marked lines show it. Its
    /// call reaches the other type's value, so the answer check fails, and the failure names the
    /// first marked line that differs.
    #[test]
    fn judge_marked_should_fail_when_two_methods_swap_their_values() {
        let (g, _) = dispatch_of(DISPATCHES[0]);
        let source = swapped(&g.program);
        assert_ne!(source, g.program);
        let run = crate::on_compiler_stack(|| {
            let scratch = Scratch::new();
            let program = checked("swapped", &source).expect("a swapped program should check");
            let stdin = scratch.0.join("stdin.txt");
            fs::write(&stdin, &g.stdin).expect("the test should write the stdin");
            let exe = scratch.0.join("program");
            build(
                "swapped",
                &source,
                &program,
                &BUILDS[0].1,
                &test_runtime(Allocator::Mimalloc),
                &exe,
            );
            run(&exe, &stdin, &scratch.0, LIMIT)
        });
        assert_eq!(run.exit, Exit::Code(0), "{source}");
        let failure = judge_marked(&[run], &g.expected)
            .expect_err("two swapped methods should fail the answer check");
        assert_eq!(failure.property, Property::Answer);
        assert!(
            failure.detail.contains("should print `@d"),
            "{}",
            failure.detail
        );
    }

    /// The expected list differs by one value from what the program prints, as when a generator
    /// rule works out a value wrong: the property fails at that line.
    #[test]
    fn judge_marked_should_fail_when_one_expected_value_changes() {
        let (mut g, run) = dispatch_of(DISPATCHES[0]);
        let last = g.expected.len() - 1;
        g.expected[last].push('!');
        let failure = judge_marked(&[run], &g.expected).expect_err("a changed value should fail");
        assert_eq!(
            (
                failure.property,
                failure
                    .detail
                    .contains(&format!("marked line {}", last + 1))
            ),
            (Property::Answer, true)
        );
    }

    /// A program that prints `@d0 a` once, as its own text and as its rewritten copy, with the
    /// known sites `known` and the expected marked lines `expected`.
    fn printing(known: Vec<Known>, expected: &[&str]) -> Generated {
        let program =
            "fn main() {\n    print(\"@b0 ok\")\n    print(\"@d0 a\")\n    print(\"@a0 ok\")\n}\n";
        Generated {
            program: program.to_string(),
            rewritten: program.to_string(),
            stdin: String::new(),
            known,
            expected: expected.iter().map(ToString::to_string).collect(),
            bound_sites: Vec::new(),
            mistakes: Vec::new(),
            cost: 0,
            plain: String::new(),
            made: Vec::new(),
            leaving_if_depth: 0,
            mut_lens: Vec::new(),
        }
    }

    /// The failed property of `judge` on `g`, if any, and the record of the builds.
    fn judged(g: &Generated) -> (Option<Property>, String) {
        let scratch = Scratch::new();
        crate::on_compiler_stack(|| judge(g, &test_runtime(Allocator::Mimalloc), &scratch.0))
            .map_or_else(
                |(f, record)| (Some(f.property), record),
                |()| (None, String::new()),
            )
    }

    #[test]
    fn judge_should_pass_when_the_marked_lines_are_the_expected_ones() {
        assert_eq!(judged(&printing(Vec::new(), &["@d0 a"])).0, None);
    }

    #[test]
    fn judge_should_fail_the_answer_check_when_a_marked_line_is_not_the_expected_one() {
        let (property, record) = judged(&printing(Vec::new(), &["@d0 b"]));
        assert_eq!(property, Some(Property::Answer));
        assert!(record.contains("==> program O0"), "{record}");
    }

    #[test]
    fn judge_should_fail_the_answer_check_when_a_known_value_is_not_printed() {
        let (property, record) = judged(&printing(vec![value("k0", "1")], &["@d0 a"]));
        assert_eq!(property, Some(Property::Answer));
        assert!(record.contains("==> program O0"), "{record}");
    }

    /// The `n`th seed of the coverage test's series, which walks the first 64.
    fn seed(n: u64) -> Vec<u8> {
        coverage::seed(n)
    }

    /// The `n`th seed's program, or its rewritten copy, passes the clean, verify and exit checks
    /// through the path `judge` takes. One test per source keeps each to five builds.
    fn seed_passes(n: u64, rewritten: bool) {
        let g = generate(&seed(n));
        let (name, source) = if rewritten {
            ("rewritten", &g.rewritten)
        } else {
            ("program", &g.program)
        };
        crate::on_compiler_stack(|| {
            let scratch = Scratch::new();
            let program =
                checked(name, source).unwrap_or_else(|f| panic!("{}: {}", f.property, f.detail));
            let stdin = scratch.0.join("stdin.txt");
            fs::write(&stdin, &g.stdin).expect("the test should write the stdin");
            judge_source(
                name,
                source,
                &program,
                &test_runtime(Allocator::Mimalloc),
                &scratch.0,
                &stdin,
            )
            .unwrap_or_else(|(f, record)| panic!("the exit check: {}\n{record}", f.detail));
        });
    }

    /// Any seed of the series, named by `SISU_FUZZ_SEED`, as the named seed tests check theirs:
    /// `SISU_FUZZ_SEED=72 cargo nextest run -p sisuc --lib seed_from_env --run-ignored only`.
    #[test]
    #[ignore = "runs only on demand, for the seed that SISU_FUZZ_SEED names"]
    fn seed_from_env_should_pass() {
        let n = env::var("SISU_FUZZ_SEED")
            .ok()
            .and_then(|s| s.parse().ok())
            .expect("SISU_FUZZ_SEED should name a seed number");
        seed_passes(n, false);
        seed_passes(n, true);
    }

    /// The yield of the single-mistake check over the fuzz seeds `0..FUZZ_SEEDS`, with every
    /// failure instead of the first: `cargo nextest run -p sisuc --lib
    /// single_mistake_check_should_hold_for_the_fuzz_seeds --run-ignored only --no-capture`. It
    /// prints the mistakes of each kind, the programs with a control, the time, and the seed and
    /// first line of each failure.
    #[test]
    #[ignore = "runs only on demand, over the seeds 0..FUZZ_SEEDS of the fuzz run"]
    fn single_mistake_check_should_hold_for_the_fuzz_seeds() {
        let (mut generating, mut judging) = (Duration::ZERO, Duration::ZERO);
        let mut kinds = [0_usize; Kind::ALL.len()];
        let mut controls = 0;
        let mut failures = Vec::new();
        for n in 0..FUZZ_SEEDS {
            let start = Instant::now();
            let g = generate(&seed(n));
            generating += start.elapsed();
            for m in &g.mistakes {
                kinds[m.kind as usize] += 1;
            }
            controls += usize::from(control_of(&g).is_some());
            let start = Instant::now();
            let result = judge_mistakes(&g);
            judging += start.elapsed();
            if let Err(f) = result {
                let first = f.detail.lines().next().unwrap_or("");
                let checker = (f.detail.lines()).find(|line| line.starts_with("the checker"));
                failures.push(format!("seed {n}: {first} / {}", checker.unwrap_or("")));
            }
        }
        for (kind, count) in Kind::ALL.iter().zip(kinds) {
            println!("{}: {count} mistakes", kind.name());
        }
        println!("programs with a control: {controls} of {FUZZ_SEEDS}");
        println!("generate: {generating:?}; judge_mistakes: {judging:?}");
        for failure in &failures {
            println!("{failure}");
        }
        assert!(
            failures.is_empty(),
            "{} seeds fail the single-mistake check",
            failures.len()
        );
    }

    /// GIVEN a program with a join and an unknown name, an error in each order
    /// WHEN the join-order check reads it
    /// THEN it fails with the join-order property, and the detail shows the swapped text
    #[test]
    fn judge_join_order_should_fail_with_the_join_order_property_when_the_swap_has_an_error() {
        let g = with_mistakes(
            "fn main() {\n    print(if nope { 1 } else { 2 })\n}\n",
            Vec::new(),
        );
        let failure = judge_join_order(&g).expect_err("an unknown name should fail the check");
        assert_eq!(failure.property, Property::JoinOrder);
        assert!(failure.detail.contains("swapped.sisu"));
        assert!(failure.detail.contains("if nope { 2 } else { 1 }"));
    }

    /// GIVEN a program with a join and an unused binding, a warning in each order
    /// WHEN the join-order check reads it
    /// THEN it passes
    #[test]
    fn judge_join_order_should_ignore_warnings() {
        let program = "fn main() {\n    let unused = 3\n    let c = [1].len() == 1\n    let x = if c { 1 } else { 2 }\n    print(x)\n}\n";
        assert!(crate::generate::swap_joins(program).is_some());
        let g = with_mistakes(program, Vec::new());
        assert!(judge_join_order(&g).is_ok());
    }

    /// `generate::swap_with` of `program`, with the probe that `judge_join_order` checks.
    fn swapped_with_probe(program: &str) -> Option<String> {
        crate::on_compiler_stack(|| crate::generate::swap_with(program, error_starts))
    }

    /// GIVEN a `??` of a `bool??` and a `bool?`, which `??` takes and the swap does not
    /// WHEN the swap reads it
    /// THEN it leaves the `??` as written, and the join-order check passes
    #[test]
    fn judge_join_order_should_leave_a_coalesce_of_optionals_of_two_depths_as_written() {
        let program = "fn main() {\n    let a: bool?? = Some(None)\n    let b: bool? = Some(true)\n    let x = a ?? b\n    print(x ?? false)\n}\n";
        assert_eq!(swapped_with_probe(program), None);
        let g = with_mistakes(program, Vec::new());
        assert!(crate::on_compiler_stack(|| judge_join_order(&g)).is_ok());
    }

    /// GIVEN a `??` whose right side takes its type from the left side: `id(None)`, `first([])`
    /// and `Some(None)` of a `u8??`
    /// WHEN the swap reads it
    /// THEN it leaves the `??` as written, because the right side has no type on the left
    /// AND the join-order check passes
    #[test]
    fn judge_join_order_should_leave_a_coalesce_whose_right_side_needs_the_left_as_written() {
        let items = "fn id<T>(x: T) -> T { x }\nfn first<T>(xs: [T]) -> T? { xs.first() }\n";
        for (left, right) in [
            ("a: u8? = Some(1)", "id(None)"),
            ("a: u8? = Some(1)", "first([])"),
            ("a: u8?? = Some(Some(1))", "Some(None)"),
        ] {
            let program = format!(
                "{items}fn main() {{\n    let {left}\n    let x = a ?? {right}\n    print(x ?? 0)\n}}\n"
            );
            assert_eq!(swapped_with_probe(&program), None, "{right}");
            let g = with_mistakes(&program, Vec::new());
            assert!(
                crate::on_compiler_stack(|| judge_join_order(&g)).is_ok(),
                "{right}"
            );
        }
    }

    /// GIVEN a `??` whose right side has a type of its own: `b`, `Some(1)` and `id(b)`
    /// WHEN the swap reads it
    /// THEN it swaps the sides, and the join-order check passes
    #[test]
    fn judge_join_order_should_swap_a_coalesce_whose_right_side_has_its_own_type() {
        let items = "fn id<T>(x: T) -> T { x }\n";
        for right in ["b", "Some(1)", "id(b)"] {
            let program = format!(
                "{items}fn main() {{\n    let a: u8? = Some(1)\n    let b: u8? = None\n    print((a ?? {right}) ?? 0)\n}}\n"
            );
            let swapped = swapped_with_probe(&program).expect("the sides should swap");
            assert!(
                swapped.contains(&format!("({right} ?? a) ?? 0")),
                "{swapped}"
            );
            let g = with_mistakes(&program, Vec::new());
            assert!(
                crate::on_compiler_stack(|| judge_join_order(&g)).is_ok(),
                "{right}"
            );
        }
    }

    /// GIVEN a `??` that ends a function body, and a `??` that ends the block of an `if`
    /// WHEN the swap reads them
    /// THEN it swaps both, and the join-order check passes
    #[test]
    fn judge_join_order_should_swap_a_coalesce_at_the_end_of_a_block() {
        for (tail, want) in [
            (
                "fn tail(a: u8?, b: u8?) -> u8? {\n    a ?? b\n}\n",
                "    b ?? a\n",
            ),
            (
                "fn tail(c: bool, a: u8?, b: u8?) -> u8? {\n    if c {\n        a ?? b\n    } else {\n        None\n    }\n}\n",
                "        b ?? a\n",
            ),
        ] {
            let call = if tail.contains("c: bool") {
                "tail(true, "
            } else {
                "tail("
            };
            let program = format!("{tail}fn main() {{\n    print({call}Some(1), None) ?? 0)\n}}\n");
            let swapped = swapped_with_probe(&program).expect("the sides should swap");
            assert!(swapped.contains(want), "{swapped}");
            let g = with_mistakes(&program, Vec::new());
            assert!(crate::on_compiler_stack(|| judge_join_order(&g)).is_ok());
        }
    }

    /// GIVEN a `??` of two `u8?`
    /// WHEN the swap reads it
    /// THEN it swaps the sides, and the join-order check passes
    #[test]
    fn judge_join_order_should_swap_a_coalesce_of_two_optionals_of_one_type() {
        let program = "fn main() {\n    let a: u8? = Some(1)\n    let b: u8? = None\n    print((a ?? b) ?? 0)\n}\n";
        let swapped = swapped_with_probe(program).expect("the sides should swap");
        assert!(swapped.contains("(b ?? a) ?? 0"), "{swapped}");
        let g = with_mistakes(program, Vec::new());
        assert!(crate::on_compiler_stack(|| judge_join_order(&g)).is_ok());
    }

    /// The join-order check over the fuzz seeds `0..FUZZ_SEEDS`. It prints the first error of
    /// each seed that fails, and how many seeds have a join.
    #[test]
    fn join_order_check_should_hold_for_the_fuzz_seeds() {
        let (mut joined, mut failures) = (0, Vec::new());
        for n in 0..FUZZ_SEEDS {
            let g = generate(&seed(n));
            joined += usize::from(crate::generate::swap_joins(&g.program).is_some());
            if let Err(f) = crate::on_compiler_stack(|| judge_join_order(&g)) {
                let error = (f.detail.lines()).find(|line| line.starts_with("error"));
                let at = (f.detail.lines()).find(|line| line.trim_start().starts_with("-->"));
                failures.push(format!(
                    "seed {n}: {} {}",
                    error.unwrap_or(""),
                    at.unwrap_or("")
                ));
            }
        }
        println!("programs with a join: {joined} of {FUZZ_SEEDS}");
        assert!(joined > 0, "a program of the fuzz seeds should have a join");
        for failure in &failures {
            println!("{failure}");
        }
        assert!(
            failures.is_empty(),
            "{} seeds fail the join-order check",
            failures.len()
        );
    }

    /// GIVEN the first seed of `0..FUZZ_SEEDS` whose `main` takes `gap_args` and has a known value
    /// site
    /// WHEN the full judge reads the program, with all properties
    /// THEN it passes, because `main` prints the length of `gap_args` after the known sites
    #[test]
    fn a_gated_main_should_pass_every_property() {
        let gated = |n: u64| {
            let data = seed(n);
            let fold = data.iter().fold(0, |fold, byte| fold ^ byte);
            fold % 8 == MAIN_ARGS_GATE
                && (generate(&data).known.iter()).any(|k| matches!(k.answer, Answer::Value(_)))
        };
        let n = (0..FUZZ_SEEDS)
            .find(|&n| gated(n))
            .expect("some gated seed should hold a known value site");
        crate::on_compiler_stack(|| program(&seed(n), &test_runtime(Allocator::Mimalloc)));
    }

    #[test]
    fn seed_0_program_passes() {
        seed_passes(0, false);
    }

    #[test]
    fn seed_0_rewritten_passes() {
        seed_passes(0, true);
    }

    #[test]
    fn seed_1_program_passes() {
        seed_passes(1, false);
    }

    #[test]
    fn seed_1_rewritten_passes() {
        seed_passes(1, true);
    }

    #[test]
    fn seed_2_program_passes() {
        seed_passes(2, false);
    }

    #[test]
    fn seed_2_rewritten_passes() {
        seed_passes(2, true);
    }

    #[test]
    fn seed_3_program_passes() {
        seed_passes(3, false);
    }

    #[test]
    fn seed_3_rewritten_passes() {
        seed_passes(3, true);
    }

    /// Seeds 0 to 3 do not call `later`, so this seed brings its `U` and `Two` to codegen.
    #[test]
    fn seed_59_program_should_pass() {
        let g = generate(&seed(59));
        assert!(
            g.program.contains("let _ = later0("),
            "seed 59 should call `later0`"
        );
        seed_passes(59, false);
    }

    /// `program` end to end, all eight builds and every check: it passes and leaves no directory
    /// behind. The first seed has rewrites, a value site and a panic site.
    #[test]
    fn program_should_pass_and_leave_no_directory_behind() {
        let tmp = Scratch::new();
        let mut found = None;
        search_seeds(0, |n| {
            let data = seed(n);
            let g = generate(&data);
            if g.rewritten != g.program && panic_sites(&g) == 1 && g.known.len() > 1 {
                found = Some(data);
            }
            found.is_some()
        });
        let data = found.expect("some seed should have rewrites, a value site and a panic site");
        crate::on_compiler_stack(|| program_in(&data, &test_runtime(Allocator::Mimalloc), &tmp.0));
        let left = fs::read_dir(&tmp.0)
            .expect("the test's directory should be readable")
            .count();
        assert_eq!(left, 0, "`program` should remove its directory");
    }

    /// The first seed with one panic site whose O0 run reaches it prints its marker last, as the
    /// marker `item.rs` writes. `judge_known` takes a run without that line for an earlier panic,
    /// so with it the answer check judged this panic site.
    #[test]
    fn a_seed_with_a_panic_site_should_print_its_marker_last() {
        let marker_of = |g: &Generated| {
            g.known
                .iter()
                .find_map(|known| matches!(known.answer, Answer::Panic(_)).then_some(&known.marker))
                .map(|marker| format!("@{marker} panics"))
        };
        let mut found = None;
        search_seeds(0, |n| {
            let g = generate(&seed(n));
            if panic_sites(&g) == 1 {
                let marker = marker_of(&g).expect("a panic site should have a marker");
                let run = o0_run(&g);
                if String::from_utf8_lossy(&run.stdout)
                    .lines()
                    .any(|l| l == marker)
                {
                    found = Some((g, marker, run));
                }
            }
            found.is_some()
        });
        let (g, marker, Run { exit, stdout, .. }) =
            found.expect("some seed's run should reach its panic site");
        assert_eq!(exit, Exit::Code(101), "{}", g.program);
        assert_eq!(
            String::from_utf8_lossy(&stdout).lines().last(),
            Some(marker.as_str()),
            "{}",
            g.program
        );
    }

    /// GIVEN the first seed whose O0 run exits 0 and prints a `dbg` line, and whose rewritten copy
    /// moves a line, so that the stderr of the two runs differs as written
    /// WHEN the rewrite check compares the two runs
    /// THEN it holds, since `unlocated` takes the `<file>:<line>:<col>: ` off each line: the text
    /// and the value of each line are the same, as no rewrite changes the argument of a `dbg`
    #[test]
    fn a_seed_with_dbg_should_pass_the_rewrite_check() {
        let mut found = None;
        search_seeds(0, |n| {
            let g = generate(&seed(n));
            if g.program.contains("dbg(") {
                let copy = Generated {
                    program: g.rewritten.clone(),
                    ..generate(&seed(n))
                };
                let (program, rewritten) = (o0_run(&g), o0_run(&copy));
                let lines = (program.stderr.split(|&b| b == b'\n'))
                    .filter(|line| dbg_location(line) > 0)
                    .count();
                if program.exit == Exit::Code(0) && lines > 0 && program.stderr != rewritten.stderr
                {
                    found = Some((program, rewritten));
                }
            }
            found.is_some()
        });
        let (program, rewritten) =
            found.expect("some seed should run `dbg` and have a rewrite that moves a line");
        assert_eq!(pair(&program, &rewritten), None);
    }

    /// A program with one bound site: the argument at `at`, which `broken` replaces.
    fn with_site(program: &str, at: Range<usize>, broken: &'static str) -> Generated {
        Generated {
            program: program.to_string(),
            rewritten: String::new(),
            stdin: String::new(),
            known: Vec::new(),
            expected: Vec::new(),
            bound_sites: vec![BoundSite {
                at,
                bound: "Eq".to_string(),
                broken,
            }],
            mistakes: Vec::new(),
            cost: 0,
            plain: String::new(),
            made: Vec::new(),
            leaving_if_depth: 0,
            mut_lens: Vec::new(),
        }
    }

    /// `fn f<T: Eq>` called with `1`, in a program of `tail` more lines of `main`, and its site.
    fn eq_site(tail: &str, broken: &'static str) -> Generated {
        let program =
            format!("fn f<T: Eq>(x: T) -> i64 {{ 1 }}\nfn main() {{\n    let _ = f(1)\n{tail}}}\n");
        let at = program.find("(1)").expect("the program should call `f`") + 1;
        with_site(&program, at..at + 1, broken)
    }

    #[test]
    fn bound_check_should_hold_when_only_the_site_breaks_its_bound() {
        judge_bounds(&eq_site("", "NoBound(x: 0)")).expect("one E0154 at the argument should pass");
    }

    #[test]
    fn bound_check_should_fail_when_the_replacement_conforms() {
        let failure = judge_bounds(&eq_site("", "2")).expect_err("no error should fail");
        assert_eq!(failure.property, Property::Bound);
        assert!(
            failure.detail.contains("reports no error"),
            "{}",
            failure.detail
        );
        // The line and column of the argument, the replaced text and the bound.
        assert!(
            failure
                .detail
                .contains("`2` replaces `1` at 3:15, to break the bound `Eq`"),
            "{}",
            failure.detail
        );
        assert_eq!(
            failure.broken.as_deref(),
            Some(
                "fn f<T: Eq>(x: T) -> i64 { 1 }\nfn main() {\n    let _ = f(2)\n}\nstruct NoBound { x: any Display }\n"
            )
        );
    }

    #[test]
    fn bound_check_should_fail_when_another_error_follows_the_one_at_the_site() {
        let failure = judge_bounds(&eq_site("    let _: i64 = \"s\"\n", "NoBound(x: 0)"))
            .expect_err("a second error elsewhere should fail");
        assert_eq!(failure.property, Property::Bound);
        assert!(
            failure.detail.contains("not E0154 at the argument"),
            "{}",
            failure.detail
        );
        // The diagnostics are in the detail, E0154 as well as the other one.
        assert!(failure.detail.contains("E0154"), "{}", failure.detail);
        assert!(failure.detail.contains("E0032"), "{}", failure.detail);
    }

    #[test]
    fn bound_check_should_fail_when_the_error_at_the_site_is_not_e0154() {
        let failure = judge_bounds(&eq_site("", "nothing"))
            .expect_err("an unknown name at the site should fail");
        assert_eq!(failure.property, Property::Bound);
        assert!(
            failure.detail.contains("not E0154 at the argument"),
            "{}",
            failure.detail
        );
    }

    #[test]
    fn bound_check_should_fail_when_another_e0154_is_not_at_the_site() {
        // The second call breaks the bound as well, so the checker reports E0154 twice.
        let failure = judge_bounds(&eq_site("    let _ = f(NoBound(x: 0))\n", "NoBound(x: 0)"))
            .expect_err("an E0154 at another argument should fail");
        assert_eq!(failure.property, Property::Bound);
        assert!(
            failure.detail.contains("not E0154 at the argument"),
            "{}",
            failure.detail
        );
    }

    /// A program with the `mistakes` of the single-mistake check and no bound site.
    fn with_mistakes(program: &str, mistakes: Vec<Mistake>) -> Generated {
        Generated {
            bound_sites: Vec::new(),
            mistakes,
            ..with_site(program, 0..0, "")
        }
    }

    /// A second definition of `f1` in `TWO`, written before the first one.
    fn duplicate_mistake() -> Mistake {
        let item = &TWO[..TWO.find("fn main").expect("TWO should have a main")];
        let name = "fn ".len();
        mistake(Kind::Duplicate, (0, ""), item, &[("E0034", name)])
    }

    /// The offset of the `n`th occurrence of `text` in `program`, counted from 0.
    fn nth(program: &str, text: &str, n: usize) -> usize {
        program
            .match_indices(text)
            .nth(n)
            .unwrap_or_else(|| panic!("the program should hold {n} + 1 times {text:?}"))
            .0
    }

    /// The mistake of `kind` that replaces `old` at `start` by `by`, with `errors` before the edit.
    fn mistake(
        kind: Kind,
        (start, old): (usize, &str),
        by: &str,
        errors: &[(&'static str, usize)],
    ) -> Mistake {
        Mistake {
            kind,
            function: None,
            at: start..start + old.len(),
            by: by.to_string(),
            errors: errors.to_vec(),
        }
    }

    const LITERAL: &str = "fn main() {\n    let v1: i64 = 5\n    print(v1)\n}\n";
    const CALLEE: &str =
        "fn f1(depth: i64) -> i64 {\n    depth\n}\nfn main() {\n    print((f1(3)))\n}\n";
    const TWO: &str =
        "fn f1(depth: i64) -> i64 {\n    5\n}\nfn main() {\n    let v1 = f1(3)\n    print(v1)\n}\n";
    /// A program with a local `n` that a mistake can rename. The mistake `yy + n[0]` gives E0033
    /// for `yy` and the extra E0068, which stands in for the cascade of a checker.
    const INDEXED: &str = "fn main() {\n    let n = 1\n    let b = n\n    print(b)\n}\n";

    /// A literal mistake of `LITERAL`: `true` for the `5`.
    fn literal_mistake() -> Mistake {
        let at = nth(LITERAL, "5", 0);
        mistake(Kind::Literal, (at, "5"), "true", &[("E0032", at)])
    }

    /// The two mistakes of `TWO`: `5` in `f1`, and the call of `f1` in `main`, replaced by `by`.
    fn two_mistakes(by: &str) -> [Mistake; 2] {
        let (five, call) = (nth(TWO, "5", 0), nth(TWO, "f1", 1));
        [
            Mistake {
                function: Some(0),
                ..mistake(Kind::Literal, (five, "5"), "true", &[("E0032", five)])
            },
            mistake(Kind::Callee, (call, "f1"), by, &[("E0052", call)]),
        ]
    }

    /// The local mistake of `program`, for the `n` that the first `= n` reads: `yy + n[0]`.
    fn indexed_mistake(program: &str, n: usize) -> Mistake {
        let at = nth(program, "= n", n) + "= ".len();
        mistake(Kind::Local, (at, "n"), "yy + n[0]", &[("E0033", at)])
    }

    #[test]
    fn single_mistake_check_should_pass_a_literal_mistake() {
        let g = with_mistakes(LITERAL, vec![literal_mistake()]);
        judge_mistakes(&g).expect("one E0032 at the literal should pass");
    }

    /// GIVEN a function that the edit writes a second time, before the first one
    /// WHEN the single-mistake check runs
    /// THEN it expects E0034 at the name of the original, which is now the second definition
    #[test]
    fn single_mistake_check_should_pass_a_duplicate_mistake() {
        judge_mistakes(&with_mistakes(TWO, vec![duplicate_mistake()]))
            .expect("one E0034 at the second definition should pass");
    }

    /// GIVEN a mistake in a function and a copy of an item, whose name the mistake may use
    /// WHEN the control is chosen
    /// THEN no control takes the copy
    #[test]
    fn control_should_take_no_duplicate_mistake() {
        let [literal, _] = two_mistakes("missing");
        let g = with_mistakes(TWO, vec![literal, duplicate_mistake()]);
        assert_eq!(control_of(&g), None);
    }

    #[test]
    fn single_mistake_check_should_pass_a_callee_mistake() {
        let at = nth(CALLEE, "f1", 1);
        let m = mistake(Kind::Callee, (at, "f1"), "missing", &[("E0052", at)]);
        judge_mistakes(&with_mistakes(CALLEE, vec![m]))
            .expect("one E0052 at the callee should pass");
    }

    #[test]
    fn single_mistake_check_should_pass_a_local_mistake_in_parentheses() {
        let program = "fn main() {\n    let v1 = 1\n    print((v1))\n}\n";
        let at = nth(program, "v1", 1);
        let m = mistake(Kind::Local, (at, "v1"), "missing", &[("E0033", at)]);
        judge_mistakes(&with_mistakes(program, vec![m]))
            .expect("an E0033 at the parenthesis before the name should pass");
    }

    #[test]
    fn single_mistake_check_should_pass_an_argument_mistake_in_parentheses() {
        let (call, arg) = (nth(CALLEE, "f1", 1), nth(CALLEE, "3", 0));
        let m = mistake(Kind::Argument, (arg, "3"), "", &[("E0053", call)]);
        judge_mistakes(&with_mistakes(CALLEE, vec![m]))
            .expect("an E0053 at the parenthesis before the call should pass");
    }

    #[test]
    fn single_mistake_check_should_pass_a_declaration_mistake_with_two_uses() {
        let program = "fn main() {\n    let v1 = [1]\n    print(v1)\n    print(\"{v1}\")\n}\n";
        let (first, uses) = (
            nth(program, "v1", 0),
            [nth(program, "v1", 1), nth(program, "v1", 2)],
        );
        let errors = uses.map(|at| ("E0033", at));
        let m = mistake(Kind::Declaration, (first, "v1"), "missing", &errors);
        judge_mistakes(&with_mistakes(program, vec![m]))
            .expect("one E0033 at each use should pass");
    }

    #[test]
    fn single_mistake_check_should_fail_when_the_edit_gives_no_error() {
        FORCE.set(Some(Force::Conforming));
        let g = with_mistakes(LITERAL, vec![literal_mistake()]);
        let failure = judge_mistakes(&g).expect_err("an edit with no error should fail");
        assert_eq!(failure.property, Property::SingleMistake);
        assert!(
            failure.detail.contains("reports no error"),
            "{}",
            failure.detail
        );
    }

    #[test]
    fn single_mistake_check_should_report_both_mistakes_of_the_control() {
        let [a, b] = two_mistakes("missing");
        judge_edit(&with_mistakes(TWO, vec![]), &[&a, &b])
            .expect("E0032 and E0052 together should pass");
    }

    #[test]
    fn single_mistake_check_should_check_the_control() {
        FORCE.set(Some(Force::QuietControl));
        let g = with_mistakes(TWO, Vec::from(two_mistakes("missing")));
        let failure = judge_mistakes(&g).expect_err("a quiet control should fail");
        assert_eq!(failure.property, Property::SingleMistake);
        assert!(
            failure.detail.contains("reports no error"),
            "{}",
            failure.detail
        );
        // The failure is the control's, not the one of a single mistake.
        assert_eq!(
            failure.detail.matches(" replaces ").count(),
            2,
            "{}",
            failure.detail
        );
    }

    #[test]
    fn single_mistake_check_should_fail_when_the_control_misses_an_error() {
        // The callee keeps its own name, so the second edit gives no error.
        let [a, b] = two_mistakes("f1");
        let failure = judge_edit(&with_mistakes(TWO, vec![]), &[&a, &b])
            .expect_err("a missing E0052 should fail");
        assert_eq!(failure.property, Property::SingleMistake);
        assert!(
            failure.detail.contains("misses E0052"),
            "{}",
            failure.detail
        );
    }

    /// GIVEN a local mistake that gives its expected E0033 and an extra E0068
    /// WHEN `judge_mistakes` checks it
    /// THEN it passes, because ADR 0054 allows extra errors
    #[test]
    fn single_mistake_check_should_allow_extra_errors() {
        let g = with_mistakes(INDEXED, vec![indexed_mistake(INDEXED, 0)]);
        judge_mistakes(&g).expect("an extra error beside the expected E0033 should pass");
    }

    /// GIVEN a local mistake that renames the first use, with its E0033 expected at the second
    /// WHEN `judge_mistakes` checks it
    /// THEN it fails with "misses", because the error at the first use is not at an offset that
    /// the walk over `(` can reach.
    #[test]
    fn single_mistake_check_should_fail_an_error_before_its_expected_offset() {
        let program = "fn main() {\n    let v1 = 1\n    print(v1)\n    print(v1)\n}\n";
        let (first, second) = (nth(program, "v1", 1), nth(program, "v1", 2));
        let m = mistake(Kind::Local, (first, "v1"), "missing", &[("E0033", second)]);
        let failure = judge_mistakes(&with_mistakes(program, vec![m]))
            .expect_err("an error before its expected offset should not match");
        assert!(
            failure.detail.contains("misses E0033"),
            "{}",
            failure.detail
        );
    }

    /// The bound check and the single-mistake check for every site of the seed `n`. The replacement
    /// of a bound site must break its bound and nothing else. Each mistake alone, then the control,
    /// must give its expected errors (ADR 0054). One seed for each test, so that each stays within
    /// its time budget and nextest runs them in parallel. The 64 tests together take the 64 seeds
    /// that `coverage::seeds` gives. Each program is generated once.
    fn seed_should_report_only_its_errors(n: u64) {
        const _: () = assert!(coverage::SEEDS == 64, "add or drop a test of a seed");
        let g = generate(&seed(n));
        judge_bounds(&g)
            .and_then(|()| judge_mistakes(&g))
            .unwrap_or_else(|f| panic!("seed {n}: property {}: {}", f.property, f.detail));
    }

    #[test]
    fn the_sites_of_seed_0_should_report_only_their_errors() {
        seed_should_report_only_its_errors(0);
    }

    #[test]
    fn the_sites_of_seed_1_should_report_only_their_errors() {
        seed_should_report_only_its_errors(1);
    }

    #[test]
    fn the_sites_of_seed_2_should_report_only_their_errors() {
        seed_should_report_only_its_errors(2);
    }

    #[test]
    fn the_sites_of_seed_3_should_report_only_their_errors() {
        seed_should_report_only_its_errors(3);
    }

    #[test]
    fn the_sites_of_seed_4_should_report_only_their_errors() {
        seed_should_report_only_its_errors(4);
    }

    #[test]
    fn the_sites_of_seed_5_should_report_only_their_errors() {
        seed_should_report_only_its_errors(5);
    }

    #[test]
    fn the_sites_of_seed_6_should_report_only_their_errors() {
        seed_should_report_only_its_errors(6);
    }

    #[test]
    fn the_sites_of_seed_7_should_report_only_their_errors() {
        seed_should_report_only_its_errors(7);
    }

    #[test]
    fn the_sites_of_seed_8_should_report_only_their_errors() {
        seed_should_report_only_its_errors(8);
    }

    #[test]
    fn the_sites_of_seed_9_should_report_only_their_errors() {
        seed_should_report_only_its_errors(9);
    }

    #[test]
    fn the_sites_of_seed_10_should_report_only_their_errors() {
        seed_should_report_only_its_errors(10);
    }

    #[test]
    fn the_sites_of_seed_11_should_report_only_their_errors() {
        seed_should_report_only_its_errors(11);
    }

    #[test]
    fn the_sites_of_seed_12_should_report_only_their_errors() {
        seed_should_report_only_its_errors(12);
    }

    #[test]
    fn the_sites_of_seed_13_should_report_only_their_errors() {
        seed_should_report_only_its_errors(13);
    }

    #[test]
    fn the_sites_of_seed_14_should_report_only_their_errors() {
        seed_should_report_only_its_errors(14);
    }

    #[test]
    fn the_sites_of_seed_15_should_report_only_their_errors() {
        seed_should_report_only_its_errors(15);
    }

    #[test]
    fn the_sites_of_seed_16_should_report_only_their_errors() {
        seed_should_report_only_its_errors(16);
    }

    #[test]
    fn the_sites_of_seed_17_should_report_only_their_errors() {
        seed_should_report_only_its_errors(17);
    }

    #[test]
    fn the_sites_of_seed_18_should_report_only_their_errors() {
        seed_should_report_only_its_errors(18);
    }

    #[test]
    fn the_sites_of_seed_19_should_report_only_their_errors() {
        seed_should_report_only_its_errors(19);
    }

    #[test]
    fn the_sites_of_seed_20_should_report_only_their_errors() {
        seed_should_report_only_its_errors(20);
    }

    #[test]
    fn the_sites_of_seed_21_should_report_only_their_errors() {
        seed_should_report_only_its_errors(21);
    }

    #[test]
    fn the_sites_of_seed_22_should_report_only_their_errors() {
        seed_should_report_only_its_errors(22);
    }

    #[test]
    fn the_sites_of_seed_23_should_report_only_their_errors() {
        seed_should_report_only_its_errors(23);
    }

    #[test]
    fn the_sites_of_seed_24_should_report_only_their_errors() {
        seed_should_report_only_its_errors(24);
    }

    #[test]
    fn the_sites_of_seed_25_should_report_only_their_errors() {
        seed_should_report_only_its_errors(25);
    }

    #[test]
    fn the_sites_of_seed_26_should_report_only_their_errors() {
        seed_should_report_only_its_errors(26);
    }

    #[test]
    fn the_sites_of_seed_27_should_report_only_their_errors() {
        seed_should_report_only_its_errors(27);
    }

    #[test]
    fn the_sites_of_seed_28_should_report_only_their_errors() {
        seed_should_report_only_its_errors(28);
    }

    #[test]
    fn the_sites_of_seed_29_should_report_only_their_errors() {
        seed_should_report_only_its_errors(29);
    }

    #[test]
    fn the_sites_of_seed_30_should_report_only_their_errors() {
        seed_should_report_only_its_errors(30);
    }

    #[test]
    fn the_sites_of_seed_31_should_report_only_their_errors() {
        seed_should_report_only_its_errors(31);
    }

    #[test]
    fn the_sites_of_seed_32_should_report_only_their_errors() {
        seed_should_report_only_its_errors(32);
    }

    #[test]
    fn the_sites_of_seed_33_should_report_only_their_errors() {
        seed_should_report_only_its_errors(33);
    }

    #[test]
    fn the_sites_of_seed_34_should_report_only_their_errors() {
        seed_should_report_only_its_errors(34);
    }

    #[test]
    fn the_sites_of_seed_35_should_report_only_their_errors() {
        seed_should_report_only_its_errors(35);
    }

    #[test]
    fn the_sites_of_seed_36_should_report_only_their_errors() {
        seed_should_report_only_its_errors(36);
    }

    #[test]
    fn the_sites_of_seed_37_should_report_only_their_errors() {
        seed_should_report_only_its_errors(37);
    }

    #[test]
    fn the_sites_of_seed_38_should_report_only_their_errors() {
        seed_should_report_only_its_errors(38);
    }

    #[test]
    fn the_sites_of_seed_39_should_report_only_their_errors() {
        seed_should_report_only_its_errors(39);
    }

    #[test]
    fn the_sites_of_seed_40_should_report_only_their_errors() {
        seed_should_report_only_its_errors(40);
    }

    #[test]
    fn the_sites_of_seed_41_should_report_only_their_errors() {
        seed_should_report_only_its_errors(41);
    }

    #[test]
    fn the_sites_of_seed_42_should_report_only_their_errors() {
        seed_should_report_only_its_errors(42);
    }

    #[test]
    fn the_sites_of_seed_43_should_report_only_their_errors() {
        seed_should_report_only_its_errors(43);
    }

    #[test]
    fn the_sites_of_seed_44_should_report_only_their_errors() {
        seed_should_report_only_its_errors(44);
    }

    #[test]
    fn the_sites_of_seed_45_should_report_only_their_errors() {
        seed_should_report_only_its_errors(45);
    }

    #[test]
    fn the_sites_of_seed_46_should_report_only_their_errors() {
        seed_should_report_only_its_errors(46);
    }

    #[test]
    fn the_sites_of_seed_47_should_report_only_their_errors() {
        seed_should_report_only_its_errors(47);
    }

    #[test]
    fn the_sites_of_seed_48_should_report_only_their_errors() {
        seed_should_report_only_its_errors(48);
    }

    #[test]
    fn the_sites_of_seed_49_should_report_only_their_errors() {
        seed_should_report_only_its_errors(49);
    }

    #[test]
    fn the_sites_of_seed_50_should_report_only_their_errors() {
        seed_should_report_only_its_errors(50);
    }

    #[test]
    fn the_sites_of_seed_51_should_report_only_their_errors() {
        seed_should_report_only_its_errors(51);
    }

    #[test]
    fn the_sites_of_seed_52_should_report_only_their_errors() {
        seed_should_report_only_its_errors(52);
    }

    #[test]
    fn the_sites_of_seed_53_should_report_only_their_errors() {
        seed_should_report_only_its_errors(53);
    }

    #[test]
    fn the_sites_of_seed_54_should_report_only_their_errors() {
        seed_should_report_only_its_errors(54);
    }

    #[test]
    fn the_sites_of_seed_55_should_report_only_their_errors() {
        seed_should_report_only_its_errors(55);
    }

    #[test]
    fn the_sites_of_seed_56_should_report_only_their_errors() {
        seed_should_report_only_its_errors(56);
    }

    #[test]
    fn the_sites_of_seed_57_should_report_only_their_errors() {
        seed_should_report_only_its_errors(57);
    }

    #[test]
    fn the_sites_of_seed_58_should_report_only_their_errors() {
        seed_should_report_only_its_errors(58);
    }

    #[test]
    fn the_sites_of_seed_59_should_report_only_their_errors() {
        seed_should_report_only_its_errors(59);
    }

    #[test]
    fn the_sites_of_seed_60_should_report_only_their_errors() {
        seed_should_report_only_its_errors(60);
    }

    #[test]
    fn the_sites_of_seed_61_should_report_only_their_errors() {
        seed_should_report_only_its_errors(61);
    }

    #[test]
    fn the_sites_of_seed_62_should_report_only_their_errors() {
        seed_should_report_only_its_errors(62);
    }

    #[test]
    fn the_sites_of_seed_63_should_report_only_their_errors() {
        seed_should_report_only_its_errors(63);
    }

    /// How many of `g`'s known answers are panics.
    fn panic_sites(g: &Generated) -> usize {
        g.known
            .iter()
            .filter(|known| matches!(known.answer, Answer::Panic(_)))
            .count()
    }

    /// `g`'s program checked, built at O0 and run on its stdin.
    fn o0_run(g: &Generated) -> Run {
        crate::on_compiler_stack(|| {
            let scratch = Scratch::new();
            let program = checked("program", &g.program).expect("a seed should check clean");
            let stdin = scratch.0.join("stdin.txt");
            fs::write(&stdin, &g.stdin).expect("the test should write the stdin");
            let exe = scratch.0.join("program");
            build(
                "program",
                &g.program,
                &program,
                &BUILDS[0].1,
                &test_runtime(Allocator::Mimalloc),
                &exe,
            );
            run(&exe, &stdin, &scratch.0, LIMIT)
        })
    }

    /// Loops nested as deep as decision 5 lets them, each run to its bound, finish at O0 within
    /// the limit, so a bound written past what the cost counts shows as `TimedOut`. No
    /// assertion on time.
    #[test]
    fn a_budget_program_should_finish_within_the_limit() {
        // Byte by byte: no types, no generic types, one instance of `Result` over two `i64`s,
        // no generic functions, no items, a statement
        // of `main`, a `while` of bound 8 and no loop label, twice more inside it, and in the
        // innermost a `print` of a literal; then every choice is the first.
        let g = generate(&[
            0, 0, 0, 0, 0, 0, 0, 1, 7, 8, 0, 0, 1, 7, 8, 0, 0, 1, 7, 8, 0, 0, 1, 0, 0, 0, 0,
        ]);
        let Run { exit, stdout, .. } = o0_run(&g);
        assert_eq!(exit, Exit::Code(0), "{}", g.program);
        // One line from each pass of the innermost loop: every loop ran to its bound. The
        // one hundred forty-four more lines are these. Two come from `lang_both`. Twelve come
        // from `any_mut_self`. Twelve come from `safe_chain_values`. Nine come from
        // `move_only_values`. Ten come from `function_values`. Four come from `closures`.
        // Ten come from `iterators_and_extensions`. Two print an `any` value.
        // Eight print what `put` wrote through.
        // Sixty-five come from `gap_forms`. Three come from `nest`. One prints its result.
        // Ten come from the `let` struct checks around calls in `main`.
        assert_eq!(
            String::from_utf8_lossy(&stdout).lines().count(),
            8 * 8 * 8 + 148
        );
    }

    /// Set in a child process that one of the tests below starts from this binary.
    const CHILD: &str = "SISU_FUZZ_PROGRAM_CHILD";

    /// Runs this binary's test `name` alone as a child process, with `TMPDIR` the empty
    /// `scratch/tmp` and `SISU_FUZZ_DUMP` `scratch/dump`.
    fn child(name: &str, scratch: &Path) -> Output {
        let tmp = scratch.join("tmp");
        fs::create_dir(&tmp).expect("the test should make the child's temporary directory");
        Command::new(env::current_exe().expect("the test binary should know its path"))
            .args([
                "--exact",
                &format!("fuzz_program::tests::{name}"),
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("TMPDIR", tmp)
            .env("SISU_FUZZ_DUMP", scratch.join("dump"))
            .output()
            .expect("the test binary should run again")
    }

    /// Asserts that `stderr` holds `first`, then each of `g`'s sources under its `==>` line, and
    /// that the child left nothing in its temporary directory.
    fn assert_record(stderr: &str, first: &str, g: &Generated, scratch: &Path) {
        let at = |text: &str| {
            stderr
                .find(text)
                .unwrap_or_else(|| panic!("stderr should hold {text:?}:\n{stderr}"))
        };
        let sections = [
            at(first),
            at(&format!("==> program\n{}", g.program)),
            at(&format!("==> rewritten\n{}", g.rewritten)),
            at(&format!("==> stdin\n{}", g.stdin)),
        ];
        assert!(sections.is_sorted(), "{sections:?}:\n{stderr}");
        let left = fs::read_dir(scratch.join("tmp"))
            .expect("the child's temporary directory should be readable")
            .count();
        assert_eq!(left, 0, "the child should remove its directory");
    }

    fn minimal_generated() -> Generated {
        let source = "fn main() {\n    print(1)\n}\n";
        Generated {
            program: source.to_string(),
            rewritten: source.to_string(),
            stdin: String::new(),
            known: Vec::new(),
            expected: Vec::new(),
            bound_sites: Vec::new(),
            mistakes: Vec::new(),
            cost: 0,
            plain: source.to_string(),
            made: Vec::new(),
            leaving_if_depth: 0,
            mut_lens: Vec::new(),
        }
    }

    #[test]
    fn a_failure_should_print_the_program() {
        if env::var_os(CHILD).is_some() {
            crate::on_compiler_stack(|| {
                FORCE.set(Some(Force::Stdout));
                let tmp = env::temp_dir();
                super::run_generated(
                    minimal_generated(),
                    &test_runtime(Allocator::Mimalloc),
                    &tmp,
                );
            });
            return;
        }
        let scratch = Scratch::new();
        let out = child("a_failure_should_print_the_program", &scratch.0);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{stderr}");
        let g = minimal_generated();
        assert_record(&stderr, "the exit check: ", &g, &scratch.0);
        let builds = [
            stderr.find("==> stdin\n"),
            stderr.find("==> program -O2 stdout\nforced\n==> program -O2 stderr\n"),
            stderr.find("==> program --rc-checks stdout\n1\n==> program --rc-checks stderr\n"),
            stderr.find("program fuzzer: the exit check failed"),
        ];
        assert!(
            builds.iter().all(Option::is_some) && builds.is_sorted(),
            "{builds:?}:\n{stderr}"
        );
        let failure = fs::read_to_string(scratch.0.join("dump/failure.txt"))
            .expect("the dump should hold failure.txt");
        assert!(failure.starts_with("the exit check: "), "{failure}");
    }

    /// libFuzzer's panic hook aborts, so the record must be written before the earlier hook runs.
    #[test]
    fn a_compiler_panic_should_leave_the_dump() {
        if env::var_os(CHILD).is_some() {
            std::panic::set_hook(Box::new(|_| std::process::abort()));
            crate::on_compiler_stack(|| {
                FORCE.set(Some(Force::CompilerPanic));
                program(&seed(0), &test_runtime(Allocator::Mimalloc));
            });
            return;
        }
        let scratch = Scratch::new();
        let out = child("a_compiler_panic_should_leave_the_dump", &scratch.0);
        let stderr = String::from_utf8_lossy(&out.stderr);
        // SIGABRT is 6 on Linux and macOS.
        assert_eq!(out.status.signal(), Some(6), "{stderr}");
        let g = generate(&seed(0));
        assert_record(&stderr, "compiler panic\n==> program\n", &g, &scratch.0);
        let dump = scratch.0.join("dump");
        let read = |name: &str| {
            fs::read_to_string(dump.join(name))
                .unwrap_or_else(|e| panic!("the dump should hold {name}: {e}"))
        };
        assert_eq!(read("program.sisu"), g.program);
        assert_eq!(read("rewritten.sisu"), g.rewritten);
        assert_eq!(read("stdin.txt"), g.stdin);
        let failure = read("failure.txt");
        assert!(failure.starts_with("compiler panic\n"), "{failure}");
        assert!(
            failure.contains("a compiler panic forced by a test"),
            "{failure}"
        );
        assert!(failure.contains("fuzz_program.rs:"), "{failure}");
        // The bound check and the single-mistake check passed, so no broken copy is left to leave.
        assert!(!dump.join("broken.sisu").exists());
    }

    /// A panic on a thread that `program` did not start, as a codegen worker's, leaves the record
    /// too. The aborting hook comes first, as in `a_compiler_panic_should_leave_the_dump`: without
    /// it, the scope panics again on the calling thread, whose hook writes the record.
    #[test]
    fn a_compiler_panic_on_another_thread_should_leave_the_dump() {
        if env::var_os(CHILD).is_some() {
            std::panic::set_hook(Box::new(|_| std::process::abort()));
            crate::on_compiler_stack(|| {
                FORCE.set(Some(Force::WorkerPanic));
                program(&seed(0), &test_runtime(Allocator::Mimalloc));
            });
            return;
        }
        let scratch = Scratch::new();
        let out = child(
            "a_compiler_panic_on_another_thread_should_leave_the_dump",
            &scratch.0,
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.signal(), Some(6), "{stderr}");
        let g = generate(&seed(0));
        assert_record(&stderr, "compiler panic\n==> program\n", &g, &scratch.0);
        let failure = fs::read_to_string(scratch.0.join("dump/failure.txt"))
            .expect("the dump should hold failure.txt");
        assert!(
            failure.contains("a compiler panic on a worker forced by a test"),
            "{failure}"
        );
    }

    /// A dump that cannot be written is reported, and the record still reaches stderr.
    #[test]
    fn a_dump_it_cannot_write_should_be_reported() {
        if env::var_os(CHILD).is_some() {
            crate::on_compiler_stack(|| {
                FORCE.set(Some(Force::CompilerPanic));
                program(&seed(0), &test_runtime(Allocator::Mimalloc));
            });
            return;
        }
        let scratch = Scratch::new();
        // A file where the dump's directory should be.
        fs::write(scratch.0.join("dump"), "").expect("the test should write the file");
        let out = child("a_dump_it_cannot_write_should_be_reported", &scratch.0);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{stderr}");
        let g = generate(&seed(0));
        assert_record(&stderr, "compiler panic\n==> program\n", &g, &scratch.0);
        assert!(stderr.contains("cannot write "), "{stderr}");
    }

    /// The first seed of the series whose program has bound sites. A new generator rule changes
    /// what each seed makes, so the test finds the seed and does not name it.
    fn bound_seed() -> u64 {
        (0..64)
            .find(|&n| !generate(&seed(n)).bound_sites.is_empty())
            .expect("a seed of the first 64 should have a bound site")
    }

    /// A failure of the bound check leaves the broken copy in the dump, and no build ran. The
    /// forced replacement of the first bound site of `bound_seed` conforms, so the property fails.
    #[test]
    fn a_failed_bound_should_leave_the_broken_copy_in_the_dump() {
        if env::var_os(CHILD).is_some() {
            crate::on_compiler_stack(|| {
                FORCE.set(Some(Force::Conforming));
                program(&seed(bound_seed()), &test_runtime(Allocator::Mimalloc));
            });
            return;
        }
        let scratch = Scratch::new();
        let out = child(
            "a_failed_bound_should_leave_the_broken_copy_in_the_dump",
            &scratch.0,
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{stderr}");
        let g = generate(&seed(bound_seed()));
        assert_record(&stderr, "the bound check: ", &g, &scratch.0);
        let dump = scratch.0.join("dump");
        let read = |name: &str| {
            fs::read_to_string(dump.join(name))
                .unwrap_or_else(|e| panic!("the dump should hold {name}: {e}"))
        };
        // The program as it is, since the forced replacement conforms.
        assert_eq!(
            read("broken.sisu"),
            format!("{}{}", g.program, crate::generate::NO_BOUND_CLASS)
        );
        let failure = read("failure.txt");
        assert!(failure.starts_with("the bound check: "), "{failure}");
        assert_eq!(read("program.sisu"), g.program);
    }

    /// A failure of the join-order check leaves the swapped program in the dump, and no build
    /// ran. The forced error makes the swapped program fail, so the test fails when `judge` does
    /// not run the check.
    #[test]
    fn a_failed_join_order_should_leave_the_swapped_copy_in_the_dump() {
        if env::var_os(CHILD).is_some() {
            crate::on_compiler_stack(|| {
                FORCE.set(Some(Force::OrderBroken));
                program(&seed(0), &test_runtime(Allocator::Mimalloc));
            });
            return;
        }
        let scratch = Scratch::new();
        let out = child(
            "a_failed_join_order_should_leave_the_swapped_copy_in_the_dump",
            &scratch.0,
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{stderr}");
        let g = generate(&seed(0));
        assert_record(&stderr, "the join-order check: ", &g, &scratch.0);
        let swapped = swapped_with_probe(&g.program).expect("the program should have a join");
        assert_eq!(
            dump_file(&scratch.0, "broken.sisu"),
            swapped + FORCED_ORDER_ERROR
        );
        let failure = dump_file(&scratch.0, "failure.txt");
        assert!(failure.starts_with("the join-order check: "), "{failure}");
    }

    /// The first seed of the series with a mistake and no bound site. So the single-mistake check
    /// is the first check that runs the checker on a copy.
    fn mistake_seed() -> u64 {
        (0..64)
            .find(|&n| {
                let g = generate(&seed(n));
                g.bound_sites.is_empty() && !g.mistakes.is_empty()
            })
            .expect("a seed of the first 64 should have a mistake and no bound site")
    }

    /// Reads `name` of the dump in `scratch`.
    fn dump_file(scratch: &Path, name: &str) -> String {
        fs::read_to_string(scratch.join("dump").join(name))
            .unwrap_or_else(|e| panic!("the dump should hold {name}: {e}"))
    }

    /// A checker panic in the bound check leaves the copy that the checker read, in `broken.sisu`.
    #[test]
    fn a_checker_panic_in_a_bound_check_should_leave_the_broken_copy_in_the_dump() {
        if env::var_os(CHILD).is_some() {
            crate::on_compiler_stack(|| {
                FORCE.set(Some(Force::CheckerPanic));
                program(&seed(bound_seed()), &test_runtime(Allocator::Mimalloc));
            });
            return;
        }
        let scratch = Scratch::new();
        let out = child(
            "a_checker_panic_in_a_bound_check_should_leave_the_broken_copy_in_the_dump",
            &scratch.0,
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{stderr}");
        let g = generate(&seed(bound_seed()));
        assert_record(&stderr, "compiler panic\n==> program\n", &g, &scratch.0);
        assert_eq!(
            dump_file(&scratch.0, "broken.sisu"),
            g.broken(&g.bound_sites[0])
        );
    }

    /// A checker panic in the single-mistake check leaves the copy with the first mistake, in
    /// `broken.sisu`.
    #[test]
    fn a_checker_panic_in_a_mistake_check_should_leave_the_broken_copy_in_the_dump() {
        if env::var_os(CHILD).is_some() {
            crate::on_compiler_stack(|| {
                FORCE.set(Some(Force::CheckerPanic));
                program(&seed(mistake_seed()), &test_runtime(Allocator::Mimalloc));
            });
            return;
        }
        let scratch = Scratch::new();
        let out = child(
            "a_checker_panic_in_a_mistake_check_should_leave_the_broken_copy_in_the_dump",
            &scratch.0,
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{stderr}");
        let g = generate(&seed(mistake_seed()));
        assert_record(&stderr, "compiler panic\n==> program\n", &g, &scratch.0);
        let m = &g.mistakes[0];
        let mut changed = g.program.clone();
        changed.replace_range(m.at.clone(), &m.by);
        assert_eq!(dump_file(&scratch.0, "broken.sisu"), changed);
    }

    #[test]
    fn select_linker_should_use_lld_only_on_linux_when_probe_succeeds() {
        assert_eq!(select_linker(true, true), Some("lld"));
        assert_eq!(select_linker(true, false), None);
        assert_eq!(select_linker(false, true), None);
        assert_eq!(select_linker(false, false), None);
    }

    #[test]
    fn backend_with_linker_should_override_only_the_linker_field() {
        let base = Backend {
            level: OptLevel::O2,
            rc_checks: true,
            linker: Some("bfd".to_owned()),
            allocator: Some(Allocator::System),
            sanitize: Some(Sanitizer::Address),
            units: Some(4),
            takes: crate::mir::Takes::On,
        };
        for expected in [Some("lld"), None] {
            let updated = backend_with_linker(&base, expected);
            assert_eq!(updated.linker.as_deref(), expected);
            assert!(matches!(updated.level, OptLevel::O2));
            assert!(updated.rc_checks);
            assert!(matches!(updated.allocator, Some(Allocator::System)));
            assert!(matches!(updated.sanitize, Some(Sanitizer::Address)));
            assert_eq!(updated.units, Some(4));
        }
    }

    const BITWISE_CONST_OPS: &[&str] = &[" & ", " | ", " ^ ", " << ", " >> ", "~"];

    /// Whether `rhs` names no user constant, function, or local.
    fn is_self_contained_const(rhs: &str) -> bool {
        let mut chars = rhs.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '0' && matches!(chars.peek(), Some('x' | 'X' | 'b' | 'B' | 'o' | 'O')) {
                chars.next();
                while chars
                    .peek()
                    .is_some_and(|ch| ch.is_ascii_alphanumeric() || *ch == '_')
                {
                    chars.next();
                }
                continue;
            }
            if c.is_ascii_alphabetic() || c == '_' {
                let mut ident = String::from(c);
                while chars
                    .peek()
                    .is_some_and(|ch| ch.is_ascii_alphanumeric() || *ch == '_')
                {
                    ident.push(chars.next().expect("peeked character should exist"));
                }
                if !matches!(
                    ident.as_str(),
                    "i8" | "i16"
                        | "i32"
                        | "i64"
                        | "u8"
                        | "u16"
                        | "u32"
                        | "u64"
                        | "min"
                        | "max"
                        | "wrapping"
                        | "true"
                        | "false"
                ) {
                    return false;
                }
            }
        }
        true
    }

    fn extract_bitwise_consts(g: &Generated) -> Vec<(String, String, Vec<&'static str>)> {
        let mut found = Vec::new();
        for line in g.rewritten.lines() {
            let Some(rest) = line.strip_prefix("const C") else {
                continue;
            };
            let Some((head, rhs)) = rest.split_once(" = ") else {
                continue;
            };
            let Some((id, ty)) = head.split_once(": ") else {
                continue;
            };
            let int_const = !id.is_empty()
                && id.bytes().all(|b| b.is_ascii_digit())
                && matches!(
                    ty,
                    "i8" | "i16" | "i32" | "i64" | "u8" | "u16" | "u32" | "u64"
                );
            if !int_const || g.program.contains(line) || !is_self_contained_const(rhs) {
                continue;
            }
            let ops: Vec<&'static str> = BITWISE_CONST_OPS
                .iter()
                .copied()
                .filter(|op| rhs.contains(op))
                .collect();
            if !ops.is_empty() {
                found.push((ty.to_string(), rhs.to_string(), ops));
            }
        }
        found
    }

    fn build_and_run_pair(program: &str, rewritten: &str) -> (Run, Run) {
        let run_one = |name: &str, source: &str| {
            crate::on_compiler_stack(|| {
                let scratch = Scratch::new();
                let program = checked(name, source).expect("the program should check clean");
                let stdin_path = scratch.0.join("stdin.txt");
                fs::write(&stdin_path, "").expect("the test should write empty stdin");
                let exe = scratch.0.join(name);
                let backend = backend_with_linker(&BUILDS[0].1, super::preferred_linker());
                build(
                    name,
                    source,
                    &program,
                    &backend,
                    &test_runtime(Allocator::Mimalloc),
                    &exe,
                );
                run(&exe, &stdin_path, &scratch.0, LIMIT)
            })
        };
        (run_one("program", program), run_one("rewritten", rewritten))
    }

    #[test]
    fn const_rewritten_bitwise_programs_should_match_built_output_via_judge_pair() {
        // GIVEN self-contained bitwise const rewrites from seeds in 0..1000 covering all six ops
        let mut covered = Vec::new();
        let mut exprs: Vec<(String, String)> = Vec::new();
        for n in 0..1_000_u64 {
            let g = generate(&coverage::seed(n));
            for (ty, rhs, ops) in extract_bitwise_consts(&g) {
                if ops.iter().any(|op| !covered.contains(op)) {
                    for op in ops {
                        if !covered.contains(&op) {
                            covered.push(op);
                        }
                    }
                    exprs.push((ty, rhs));
                }
            }
            if covered.len() == BITWISE_CONST_OPS.len() {
                break;
            }
        }
        assert_eq!(
            covered.len(),
            BITWISE_CONST_OPS.len(),
            "seeds in 0..1000 should cover all six bitwise const ops, covered={covered:?}"
        );
        // WHEN one program prints each rhs at run time and another prints each as a const
        let mut runtime_src = String::from("fn main() {\n");
        let mut const_src = String::new();
        let mut const_main = String::from("fn main() {\n");
        for (i, (ty, rhs)) in exprs.iter().enumerate() {
            writeln!(runtime_src, "    let x{i}: {ty} = {rhs}\n    print(x{i})")
                .expect("writing to a String should succeed");
            writeln!(const_src, "const C{i}: {ty} = {rhs}")
                .expect("writing to a String should succeed");
            writeln!(const_main, "    print(C{i})").expect("writing to a String should succeed");
        }
        runtime_src.push_str("}\n");
        const_main.push_str("}\n");
        let rewritten_src = format!("{const_src}{const_main}");

        // THEN judge_pair agrees on exit, stdout, and unlocated stderr
        let (orig, rewritten) = build_and_run_pair(&runtime_src, &rewritten_src);
        judge_pair(&orig, &rewritten).unwrap_or_else(|failure| {
            panic!(
                "{} ({})\nruntime:\n{}\nconst:\n{}\nruntime src:\n{runtime_src}\nconst src:\n{rewritten_src}",
                failure.property,
                failure.detail,
                String::from_utf8_lossy(&orig.stdout),
                String::from_utf8_lossy(&rewritten.stdout),
            )
        });
    }

    #[test]
    fn fuzz_judges_should_reject_bad_panic_format_and_mismatched_let_struct_ids() {
        let mk_run = |exit: Exit, stdout: &str, stderr: &str| Run {
            exit,
            stdout: stdout.as_bytes().to_vec(),
            stderr: stderr.as_bytes().to_vec(),
        };
        let marker = crate::generate::panic_line("k1");
        let bad_prefix = mk_run(Exit::Code(101), &format!("{marker}\n"), "other: boom\n");
        let bad_msg = mk_run(
            Exit::Code(101),
            &format!("{marker}\n"),
            &format!("{} x: wrong\n", super::PANIC),
        );
        let known = [Known {
            marker: "k1".to_string(),
            answer: Answer::Panic("boom"),
        }];
        assert!(judge_known(&bad_prefix, &known).is_err());
        assert!(judge_known(&bad_msg, &known).is_err());

        let runs_ok: Vec<Run> = (0..BUILDS.len())
            .map(|_| mk_run(Exit::Code(0), "@b 1\n@babc 1\n@b1 1\n@a1 1\n", ""))
            .collect();
        assert!(judge_let_struct(&runs_ok).is_ok());
        let runs_mismatch: Vec<Run> = (0..BUILDS.len())
            .map(|_| mk_run(Exit::Code(0), "@b1 1\n@a2 1\n", ""))
            .collect();
        assert!(judge_let_struct(&runs_mismatch).is_err());
    }
}
