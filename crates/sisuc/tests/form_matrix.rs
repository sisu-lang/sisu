//! The form matrix: each value of `form_matrix.txt` (a small expression) in each of its contexts (a
//! place where an expression can go). The front end and text renderer must not crash on any
//! program, and each safe fix must keep the contract of `sisuc::safe_fix_breaches`. Most of the
//! programs are wrong. `make form-matrix` runs it, and CI too; `make test` does not.

use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::process::Command;

/// The parsed sections of `form_matrix.txt`, with template parts pre-split around `{stmt}` so each
/// cell builds its program on demand without keeping all programs in memory.
struct Forms {
    template_head: String,
    template_mid: String,
    template_mid2: String,
    template_tail: String,
    failed_head: String,
    failed_tail: String,
    values: Vec<String>,
    failed_values: Vec<String>,
    contexts: Vec<String>,
}

impl Forms {
    fn total(&self) -> usize {
        (self.values.len() + self.failed_values.len()) * self.contexts.len()
    }

    fn bare_template(&self) -> String {
        let mut out = String::with_capacity(
            self.template_head.len()
                + self.template_mid.len()
                + self.template_mid2.len()
                + self.template_tail.len(),
        );
        out.push_str(&self.template_head);
        out.push_str(&self.template_mid);
        out.push_str(&self.template_mid2);
        out.push_str(&self.template_tail);
        out
    }

    /// Builds the program at `index`: its kind, source text, injected statement, and the byte
    /// offset of the first injected statement.
    fn program_at(&self, index: usize) -> (&'static str, String, String, usize) {
        let normal = self.values.len() * self.contexts.len();
        if index < normal {
            let context = &self.contexts[index / self.values.len()];
            let value = &self.values[index % self.values.len()];
            let stmt = context.replace('$', value);
            let mut program = String::with_capacity(
                self.template_head.len()
                    + self.template_mid.len()
                    + self.template_mid2.len()
                    + self.template_tail.len()
                    + stmt.len() * 3,
            );
            program.push_str(&self.template_head);
            program.push_str(&stmt);
            program.push_str(&self.template_mid);
            program.push_str(&stmt);
            program.push_str(&self.template_mid2);
            program.push_str(&stmt);
            program.push_str(&self.template_tail);
            ("template", program, stmt, self.template_head.len())
        } else {
            let offset = index - normal;
            let context = &self.contexts[offset / self.failed_values.len()];
            let value = &self.failed_values[offset % self.failed_values.len()];
            let stmt = context.replace('$', value);
            let mut program =
                String::with_capacity(self.failed_head.len() + stmt.len() + self.failed_tail.len());
            program.push_str(&self.failed_head);
            program.push_str(&stmt);
            program.push_str(&self.failed_tail);
            ("failed", program, stmt, self.failed_head.len())
        }
    }
}

fn forms() -> Forms {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/form_matrix.txt");
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{} should be readable: {e}", path.display()));
    let mut template = String::new();
    let mut failed = String::new();
    let mut values = Vec::new();
    let mut failed_values = Vec::new();
    let mut contexts = Vec::new();
    let mut section = "";
    for line in text.lines() {
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']'))
            && ["template", "failed", "values", "failed values", "contexts"].contains(&name)
        {
            section = name;
            continue;
        }
        match section {
            "template" => {
                template.push_str(line);
                template.push('\n');
            }
            "failed" => {
                failed.push_str(line);
                failed.push('\n');
            }
            _ if line.trim().is_empty() || line.starts_with('#') => {}
            "values" => values.push(line.to_string()),
            "failed values" => failed_values.push(line.to_string()),
            "contexts" => contexts.push(line.to_string()),
            _ => {}
        }
    }
    assert_eq!(
        template.matches("{stmt}").count(),
        3,
        "the template should have a `{{stmt}}` in a generic function, in a failing function, and in `main`"
    );
    assert_eq!(
        failed.matches("{stmt}").count(),
        1,
        "the function whose bound failed should have one `{{stmt}}`"
    );
    assert!(
        !failed_values.is_empty() && failed_values.iter().all(|v| v.contains('u')),
        "each value of `[failed values]` should read `u`, and there should be one"
    );
    assert!(
        contexts.iter().all(|c| c.contains('$')),
        "each context should have a `$` for the value"
    );
    let (template_head, rest) = template
        .split_once("{stmt}")
        .expect("template should have a first `{stmt}`");
    let (template_mid, rest) = rest
        .split_once("{stmt}")
        .expect("template should have a second `{stmt}`");
    let (template_mid2, template_tail) = rest
        .split_once("{stmt}")
        .expect("template should have a third `{stmt}`");
    let (failed_prefix, failed_tail) = failed
        .split_once("{stmt}")
        .expect("failed section should have `{stmt}`");
    let mut failed_head = String::with_capacity(
        template_head.len()
            + template_mid.len()
            + template_mid2.len()
            + template_tail.len()
            + failed_prefix.len(),
    );
    failed_head.push_str(template_head);
    failed_head.push_str(template_mid);
    failed_head.push_str(template_mid2);
    failed_head.push_str(template_tail);
    failed_head.push_str(failed_prefix);
    Forms {
        template_head: template_head.to_string(),
        template_mid: template_mid.to_string(),
        template_mid2: template_mid2.to_string(),
        template_tail: template_tail.to_string(),
        failed_head,
        failed_tail: failed_tail.to_string(),
        values,
        failed_values,
        contexts,
    }
}

/// Formats a caught panic payload as text for failure output.
fn panic_message(payload: &(dyn Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "non-string panic payload".to_string()
    }
}

/// The number of tests that share the programs. Each part is one test, so that nextest spreads
/// them over the cores.
const PARTS: usize = 16;

/// The part of the program at `index`. Not slices: the contexts of `form_matrix.txt` are in groups,
/// so slices would give the parts unequal costs.
fn part(index: usize) -> usize {
    index % PARTS
}

/// The indexes of the programs of part `n`, out of `total` programs.
fn part_indexes(n: usize, total: usize) -> impl Iterator<Item = usize> {
    (0..total).filter(move |&i| part(i) == n)
}

/// Checks each program of part `n` in one in-process pass, asserting no panic and no safe-fix
/// contract breach.
fn check_part(n: usize) {
    let forms = forms();
    let total = forms.total();
    let (checked, crashes, breaches) = std::thread::Builder::new()
        .stack_size(sisuc::STACK_SIZE)
        .spawn(move || {
            let mut checked = 0usize;
            let mut crashes = Vec::new();
            let mut breaches = Vec::new();
            for i in part_indexes(n, total) {
                checked += 1;
                let (which, program, stmt, stmt_start) = forms.program_at(i);
                // `Stone.peek` is the one template method with a safe W0002 fix. Re-test it only
                // when `stmt` mentions `Stone` or `peek`; the template test checks it alone.
                let fixes_from =
                    (!(stmt.contains("Stone") || stmt.contains("peek"))).then_some(stmt_start);
                match catch_unwind(AssertUnwindSafe(|| {
                    sisuc::check_form_matrix(&program, fixes_from)
                })) {
                    Ok(found) => {
                        for b in found {
                            breaches.push(format!("{which}: {stmt}\n  {b}"));
                        }
                    }
                    Err(payload) => {
                        crashes.push(format!(
                            "{which}: {stmt}\n  panicked: {}",
                            panic_message(&*payload)
                        ));
                    }
                }
            }
            (checked, crashes, breaches)
        })
        .expect("the thread should start")
        .join()
        .expect("the part thread should join without panicking");
    assert!(
        crashes.is_empty(),
        "part {n}: front end panicked on {} of {checked} programs:\n{}",
        crashes.len(),
        crashes.join("\n")
    );
    assert!(
        breaches.is_empty(),
        "part {n}: {} safe fixes break their contract:\n{}",
        breaches.len(),
        breaches.join("\n")
    );
}

/// Each part is one test, so that nextest spreads the parts over the cores.
macro_rules! parts {
    ($($name:ident => $n:expr),+ $(,)?) => {
        $(
            /// GIVEN each value of `[values]` in each of its contexts, in `main`, in a generic
            /// function, and in a failing function
            /// AND each value of `[failed values]` in each context, in a function whose bound
            /// failed, in a program of its own
            /// WHEN the front end checks and renders each program of the part
            /// THEN no run crashes
            /// AND each safe fix, applied alone, removes the diagnostics that carry it and adds
            /// no syntax error.
            #[test]
            fn $name() {
                check_part($n);
            }
        )+

        /// The `n` of each part test.
        const TESTED_PARTS: [usize; PARTS] = [$($n),+];

        // Each of `0..PARTS` is in `TESTED_PARTS` exactly once.
        const _: () = {
            let mut n = 0;
            while n < PARTS {
                let mut count = 0;
                let mut i = 0;
                while i < PARTS {
                    if TESTED_PARTS[i] == n {
                        count += 1;
                    }
                    i += 1;
                }
                assert!(count == 1, "each part should have one test");
                n += 1;
            }
        };
    };
}

parts! {
    each_form_in_each_position_should_check_with_no_crash_and_no_breaking_safe_fix_part_00 => 0,
    each_form_in_each_position_should_check_with_no_crash_and_no_breaking_safe_fix_part_01 => 1,
    each_form_in_each_position_should_check_with_no_crash_and_no_breaking_safe_fix_part_02 => 2,
    each_form_in_each_position_should_check_with_no_crash_and_no_breaking_safe_fix_part_03 => 3,
    each_form_in_each_position_should_check_with_no_crash_and_no_breaking_safe_fix_part_04 => 4,
    each_form_in_each_position_should_check_with_no_crash_and_no_breaking_safe_fix_part_05 => 5,
    each_form_in_each_position_should_check_with_no_crash_and_no_breaking_safe_fix_part_06 => 6,
    each_form_in_each_position_should_check_with_no_crash_and_no_breaking_safe_fix_part_07 => 7,
    each_form_in_each_position_should_check_with_no_crash_and_no_breaking_safe_fix_part_08 => 8,
    each_form_in_each_position_should_check_with_no_crash_and_no_breaking_safe_fix_part_09 => 9,
    each_form_in_each_position_should_check_with_no_crash_and_no_breaking_safe_fix_part_10 => 10,
    each_form_in_each_position_should_check_with_no_crash_and_no_breaking_safe_fix_part_11 => 11,
    each_form_in_each_position_should_check_with_no_crash_and_no_breaking_safe_fix_part_12 => 12,
    each_form_in_each_position_should_check_with_no_crash_and_no_breaking_safe_fix_part_13 => 13,
    each_form_in_each_position_should_check_with_no_crash_and_no_breaking_safe_fix_part_14 => 14,
    each_form_in_each_position_should_check_with_no_crash_and_no_breaking_safe_fix_part_15 => 15,
}

/// GIVEN the template of `form_matrix.txt` with each `{stmt}` empty
/// WHEN `sisu check` runs on it and `check_form_matrix` checks all safe fixes
/// THEN it ends with no error and no safe-fix breach.
#[test]
fn template_should_check_with_no_error() {
    let program = forms().bare_template();
    let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .args(["check", "-e", &program])
        .output()
        .expect("sisu should start");
    assert!(
        out.status.success(),
        "the template should check with no error:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let breaches = std::thread::Builder::new()
        .stack_size(sisuc::STACK_SIZE)
        .spawn(move || sisuc::check_form_matrix(&program, None))
        .expect("the thread should start")
        .join()
        .expect("the template safe-fix check should not panic");
    assert!(
        breaches.is_empty(),
        "the template should have no safe-fix breach:\n{}",
        breaches.join("\n")
    );
}

/// GIVEN the forms of `form_matrix.txt` and the split of `part`
/// WHEN the indexes of each part and the generated cells of `program_at` are checked
/// THEN each index is in exactly one part. `program_at` inserts every value in every context
/// in all three template slots and in the failed function.
#[test]
fn parts_should_hold_each_program_once() {
    let forms = forms();
    let total = forms.total();
    let mut seen: Vec<usize> = (0..PARTS).flat_map(|n| part_indexes(n, total)).collect();
    seen.sort_unstable();
    assert_eq!(
        seen,
        (0..total).collect::<Vec<_>>(),
        "each index should be in one part"
    );
    let mut index = 0usize;
    let base_template_len = forms.template_head.len()
        + forms.template_mid.len()
        + forms.template_mid2.len()
        + forms.template_tail.len();
    for context in &forms.contexts {
        for value in &forms.values {
            let expected_stmt = context.replace('$', value);
            let (which, program, stmt, stmt_start) = forms.program_at(index);
            assert_eq!(which, "template", "cell {index} should be a template cell");
            assert_eq!(
                stmt, expected_stmt,
                "cell {index} should match value/context"
            );
            assert_eq!(
                stmt_start,
                forms.template_head.len(),
                "cell {index} should report the first template insertion offset"
            );
            assert_eq!(
                program.len(),
                base_template_len + expected_stmt.len() * 3,
                "cell {index} should insert the statement three times"
            );
            assert_eq!(
                &program[stmt_start..stmt_start + expected_stmt.len()],
                expected_stmt.as_str(),
                "cell {index} should hold the statement in the generic function"
            );
            let second_start = stmt_start + expected_stmt.len() + forms.template_mid.len();
            assert_eq!(
                &program[second_start..second_start + expected_stmt.len()],
                expected_stmt.as_str(),
                "cell {index} should hold the statement in the failing function"
            );
            let third_start = second_start + expected_stmt.len() + forms.template_mid2.len();
            assert_eq!(
                &program[third_start..third_start + expected_stmt.len()],
                expected_stmt.as_str(),
                "cell {index} should hold the statement in `main`"
            );
            index += 1;
        }
    }
    let base_failed_len = forms.failed_head.len() + forms.failed_tail.len();
    for context in &forms.contexts {
        for value in &forms.failed_values {
            let expected_stmt = context.replace('$', value);
            let (which, program, stmt, stmt_start) = forms.program_at(index);
            assert_eq!(which, "failed", "cell {index} should be a failed cell");
            assert_eq!(
                stmt, expected_stmt,
                "cell {index} should match value/context"
            );
            assert_eq!(
                stmt_start,
                forms.failed_head.len(),
                "cell {index} should report the failed-function insertion offset"
            );
            assert_eq!(
                program.len(),
                base_failed_len + expected_stmt.len(),
                "cell {index} should insert the statement once"
            );
            assert_eq!(
                &program[stmt_start..stmt_start + expected_stmt.len()],
                expected_stmt.as_str(),
                "cell {index} should hold the statement in `failed`"
            );
            index += 1;
        }
    }
    assert_eq!(
        index, total,
        "there should be one program for each value in each context"
    );
}

/// GIVEN the forms of `form_matrix.txt` and a new, empty directory in `FORM_MATRIX_DUMP`
/// WHEN the test runs
/// THEN each program is in `<index>.sisu` there, the index padded to 5 digits, so that
/// `scripts/diag_diff.py` can compare two builds on them.
#[test]
#[ignore = "a dump for diag_diff"]
fn programs_should_dump_when_asked() {
    let dir =
        std::env::var_os("FORM_MATRIX_DUMP").expect("FORM_MATRIX_DUMP should name a directory");
    let dir = Path::new(&dir);
    std::fs::create_dir_all(dir).expect("the dump directory should be made");
    let empty = std::fs::read_dir(dir)
        .expect("the dump directory should be read")
        .next()
        .is_none();
    assert!(empty, "the dump directory should be new and empty");
    let forms = forms();
    for index in 0..forms.total() {
        let (_, program, _, _) = forms.program_at(index);
        std::fs::write(dir.join(format!("{index:05}.sisu")), program)
            .expect("the program should be written");
    }
}
