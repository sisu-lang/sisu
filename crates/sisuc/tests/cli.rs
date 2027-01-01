//! End to end: the `sisu` command line.

use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

mod scratch_path;

/// Builds `source`, saved as `<name>.sisu`, with `--emit tokens`. Returns stdout when the exit code
/// is 0.
fn emit_tokens(name: &str, source: &str) -> String {
    let out = run_on(name, source, &["build", "--emit", "tokens"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// One test for each case, so nextest runs them in parallel. `exact` compares all of stdout and
/// `prefix` compares only its start. The source file is named after the test.
macro_rules! emit_tokens_cases {
    (@check exact $stdout:expr, $expected:expr) => {
        assert_eq!($stdout, $expected);
    };
    (@check prefix $stdout:expr, $expected:expr) => {
        assert!($stdout.starts_with($expected), "{}", $stdout);
    };
    ($($(#[$meta:meta])* $name:ident($source:expr) $kind:ident $expected:expr;)*) => {
        $(
            $(#[$meta])*
            #[test]
            fn $name() {
                let stdout = emit_tokens(stringify!($name), $source);
                emit_tokens_cases!(@check $kind stdout, $expected);
            }
        )*
    };
}

emit_tokens_cases! {
    /// GIVEN a file that holds `fn main() {}`
    /// WHEN it is built with `--emit tokens`
    /// THEN the output starts with the `Fn` token at 1:1 and the `Ident` token at 1:4
    emit_tokens_should_print_each_token_with_its_line_and_column("fn main() {}\n")
        prefix "1:1 Fn fn\n1:4 Ident main\n";
    /// GIVEN a source with the character literals `'ä'` and `'\n'`
    /// WHEN it is built with `--emit tokens`
    /// THEN the output starts with two `Char` tokens, at 1:1 and at 1:5, that show each literal
    emit_tokens_should_print_a_char_token_for_each_character_literal("'ä' '\\n'\n")
        prefix "1:1 Char 'ä'\n1:5 Char '\\n'\n";
    /// GIVEN a source that holds only the literal `1.5e3`
    /// WHEN it is built with `--emit tokens`
    /// THEN the output is one `Float` token, then `Newline` and `Eof` at 1:6
    emit_tokens_should_print_a_float_token_for_a_literal_with_an_exponent("1.5e3\n")
        exact "1:1 Float 1.5e3\n1:6 Newline\n1:6 Eof\n";
    /// GIVEN a source that holds `x ** 2`
    /// WHEN it is built with `--emit tokens`
    /// THEN the output has one `StarStar` token between the `Ident` and the `Int` tokens
    emit_tokens_should_print_a_star_star_token_for_the_power_operator("x ** 2\n")
        exact "1:1 Ident x\n1:3 StarStar **\n1:6 Int 2\n1:7 Newline\n1:7 Eof\n";
    /// GIVEN a source that holds only `todo`
    /// WHEN it is built with `--emit tokens`
    /// THEN the output is a `Todo` token, then `Newline` and `Eof`
    emit_tokens_should_print_a_todo_token_for_the_todo_keyword("todo\n")
        exact "1:1 Todo todo\n1:5 Newline\n1:5 Eof\n";
    /// GIVEN a source that prints the string `"{x:>8.2}"`
    /// WHEN it is built with `--emit tokens`
    /// THEN the output has the tokens `StrHead`, `Ident`, `FormatSpec` with `:>8.2`, and `StrTail`
    emit_tokens_should_print_a_format_spec_token_inside_an_interpolated_string("print(\"{x:>8.2}\")\n")
        exact "1:1 Ident print\n1:6 LParen (\n1:7 StrHead \"{\n1:9 Ident x\n1:10 FormatSpec :>8.2\n1:15 StrTail }\"\n1:17 RParen )\n1:18 Newline\n1:18 Eof\n";
    /// GIVEN a source that holds only `enum`
    /// WHEN it is built with `--emit tokens`
    /// THEN the output is an `Enum` token and then `Eof`
    emit_tokens_should_print_an_enum_token_for_the_enum_keyword("enum\n")
        exact "1:1 Enum enum\n1:5 Eof\n";
    /// GIVEN a source that holds `match =>`
    /// WHEN it is built with `--emit tokens`
    /// THEN the output is a `Match` token, a `FatArrow` token and `Eof`
    emit_tokens_should_print_match_and_fat_arrow_tokens("match =>\n")
        exact "1:1 Match match\n1:7 FatArrow =>\n1:9 Eof\n";
    /// GIVEN a source that holds `| ..= ||`
    /// WHEN it is built with `--emit tokens`
    /// THEN the output is the tokens `Pipe`, `DotDotEq` and `OrOr`, then `Eof`
    emit_tokens_should_print_pipe_inclusive_range_and_or_or_tokens("| ..= ||\n")
        exact "1:1 Pipe |\n1:3 DotDotEq ..=\n1:7 OrOr ||\n1:9 Eof\n";
}

/// GIVEN a source with `class`, `None`, `is`, `self`, `.`, `?`, `?.`, `??` and `_`
/// WHEN it is built with `--emit tokens`
/// THEN the first nine token names are `Reserved`, `NoneKw`, `Ident`, `SelfKw`, `Dot`,
/// `Question`, `QuestionDot`, `QuestionQuestion` and `Underscore`
#[test]
fn emit_tokens_should_name_the_class_none_and_optional_chaining_tokens() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    fs::write(
        dir.join("emit_new_tokens.sisu"),
        "class None is self . ? ?. ?? _",
    )
    .expect("writes");
    let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .current_dir(dir)
        .args(["build", "--emit", "tokens", "emit_new_tokens.sisu"])
        .output()
        .expect("sisu starts");
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    let names: Vec<&str> = stdout
        .lines()
        .map(|l| l.split(' ').nth(1).expect("name column"))
        .collect();
    assert_eq!(
        names[..9],
        [
            "Reserved",
            "NoneKw",
            "Ident",
            "SelfKw",
            "Dot",
            "Question",
            "QuestionDot",
            "QuestionQuestion",
            "Underscore"
        ]
    );
}

/// GIVEN a source with a character literal, a string with two holes and a plain string
/// WHEN it is built with `--emit tokens`
/// THEN the output has `StrHead`, `StrMiddle` and `StrTail` tokens around the holes, and a `Str`
/// token
/// for the plain string
#[test]
fn emit_tokens_should_split_an_interpolated_string_into_head_middle_and_tail_tokens() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    fs::write(
        dir.join("emit_tokens_strings.sisu"),
        "let c = 'a'\nprint(\"a{c}b{c}c\" + \"d\")\n",
    )
    .expect("writes");
    let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .current_dir(dir)
        .args(["build", "--emit", "tokens", "emit_tokens_strings.sisu"])
        .output()
        .expect("sisu starts");
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    for line in [
        "1:9 Char 'a'\n",
        "2:7 StrHead \"a{\n2:10 Ident c\n2:11 StrMiddle }b{\n2:14 Ident c\n2:15 StrTail }c\"\n",
        "2:21 Str \"d\"\n",
    ] {
        assert!(stdout.contains(line), "{stdout}");
    }
}

/// GIVEN a source with the words `import` and `const` on two lines
/// WHEN it is built with `--emit tokens`
/// THEN `import` is a `Reserved` token at 1:1 and `const` is a `Const` token at 2:1
#[test]
fn emit_tokens_should_print_reserved_and_const_words_as_their_own_tokens() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    fs::write(dir.join("emit_tokens_reserved.sisu"), "import\nconst\n").expect("writes");
    let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .current_dir(dir)
        .args(["build", "--emit", "tokens", "emit_tokens_reserved.sisu"])
        .output()
        .expect("sisu starts");
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.starts_with("1:1 Reserved import\n"), "{stdout}");
    assert!(stdout.contains("\n2:1 Const const\n"), "{stdout}");
}

/// GIVEN a source that holds `a $ b`
/// WHEN it is built with `--emit tokens`
/// THEN the exit code is 1, the first diagnostic is an error, and it is E0010 at 1:3 of the file
#[test]
fn emit_tokens_should_exit_1_with_e0010_when_the_source_has_an_unknown_character() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    fs::write(dir.join("lexer_error_exits_1.sisu"), "a $ b\n").expect("writes");
    let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .current_dir(dir)
        .args(["build", "--emit", "tokens", "lexer_error_exits_1.sisu"])
        .output()
        .expect("sisu starts");
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(at_severity(&stderr, "error") == Some(0), "{stderr}");
    assert!(
        stderr
            .contains("error[E0010]: unexpected character `$`\n --> lexer_error_exits_1.sisu:1:3"),
        "{stderr}"
    );
}

/// GIVEN a source that holds a stray bracket
/// WHEN it is built with `--emit tokens` and with `--emit ast`
/// THEN each run exits 1 and the first diagnostic on stderr is an error
///
/// A source the lexer cannot finish (a stray bracket) fails `--emit tokens` and `--emit ast`.
#[test]
fn emit_tokens_and_ast_should_exit_1_when_the_lexer_cannot_finish_the_source() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    fs::write(dir.join("unlexable_source.sisu"), ")\n").expect("writes");
    for stage in ["tokens", "ast"] {
        let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
            .current_dir(dir)
            .args(["build", "--emit", stage, "unlexable_source.sisu"])
            .output()
            .expect("sisu starts");
        assert_eq!(out.status.code(), Some(1), "{stage}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            at_severity(&stderr, "error") == Some(0),
            "{stage}: {stderr}"
        );
    }
}

/// GIVEN a program with `struct Point { abscissa: i64 }`, which `main` builds and reads
/// WHEN it is built with `--emit ast`, with `--emit tir` and with `--emit mir`
/// THEN each run exits 0, and each output holds the struct's name and its field's name
#[test]
fn struct_should_appear_in_each_dump() {
    let source = "struct Point { abscissa: i64 }\nfn main() {\n    let p = Point(abscissa: 1)\n    print(p.abscissa)\n}\n";
    for stage in ["ast", "tir", "mir"] {
        let out = run_on("struct_dump", source, &["build", "--emit", stage]);
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert_eq!(
            out.status.code(),
            Some(0),
            "{stage}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            stdout.contains("Point") && stdout.contains("abscissa"),
            "{stage}: {stdout}"
        );
    }
}

/// GIVEN no arguments, `help`, `-h` or `--help`
/// WHEN `sisu` runs
/// THEN it exits 0, stdout names `build`, `run`, `check` and `explain`, and stderr is empty
///
/// No arguments, `help`, `-h` and `--help` print the usage to stdout and exit 0.
#[test]
fn usage_should_print_to_stdout_and_exit_0_when_help_is_asked_for() {
    for args in [&[][..], &["help"], &["-h"], &["--help"]] {
        let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
            .args(args)
            .output()
            .expect("sisu starts");
        assert_eq!(out.status.code(), Some(0), "{args:?}");
        let stdout = String::from_utf8_lossy(&out.stdout);
        for command in ["build", "run", "check", "explain"] {
            assert!(stdout.contains(command), "{args:?}: {stdout}");
        }
        assert_eq!(String::from_utf8_lossy(&out.stderr), "", "{args:?}");
    }
}

/// GIVEN a stdout that is `/dev/full`
/// WHEN `sisu` prints help, the version, an explanation or any emitted stage
/// THEN it exits 1 and stderr says it cannot write to stdout because no space is left
///
/// Help, version, an explanation and an emitted stage that cannot be written are a tool error,
/// not a panic or a silent success.
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "writes to /dev/full, which only Linux has"
)]
fn sisu_should_exit_1_with_a_tool_error_when_stdout_is_full() {
    const MAIN: &str = "fn main() { print(1) }";
    for args in [
        &[][..],
        &["--help"],
        &["help"],
        &["build", "--help"],
        &["--version"],
        &["explain", "E0001"],
        &["build", "--emit", "tokens", "-e", MAIN],
        &["build", "--emit", "ast", "-e", MAIN],
        &["build", "--emit", "tir", "-e", MAIN],
        &["build", "--emit", "mir", "-e", MAIN],
        &["build", "--emit", "ir", "-e", MAIN],
        &["build", "--emit", "ir-raw", "-e", MAIN],
    ] {
        let full = fs::File::options()
            .write(true)
            .open("/dev/full")
            .expect("/dev/full exists on Linux");
        let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
            .args(args)
            .stdout(full)
            .output()
            .expect("sisu starts");
        assert_eq!(out.status.code(), Some(1), "{args:?}: {:?}", out.status);
        assert_eq!(
            String::from_utf8_lossy(&out.stderr),
            "sisu: cannot write to stdout: No space left on device (os error 28)\n",
            "{args:?}"
        );
    }
}

/// GIVEN a stdout pipe whose read end is closed
/// WHEN `sisu` prints `--help` or an explanation
/// THEN it exits 0 and stderr is empty
///
/// A reader that has already left is a quiet end, not an error: `sisu --help | head -1`. The read
/// end is closed before `sisu` starts, so the write fails every time.
#[test]
fn sisu_should_exit_0_and_print_no_error_when_stdout_is_a_closed_pipe() {
    // `--help` is written by clap in several writes, `explain` by `print_stdout`.
    for args in [&["--help"][..], &["explain", "E0001"]] {
        let (reader, writer) = std::io::pipe().expect("a pipe should open");
        drop(reader);
        let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
            .args(args)
            .stdout(writer)
            .stderr(Stdio::piped())
            .output()
            .expect("sisu starts");
        assert_eq!(out.status.code(), Some(0), "{args:?}: {:?}", out.status);
        assert_eq!(String::from_utf8_lossy(&out.stderr), "", "{args:?}");
    }
}

/// GIVEN an unknown command, a missing argument, a repeated file or a flag the command does not
/// allow
/// WHEN `sisu` runs
/// THEN it exits 2 with clap's error on stderr and nothing on stdout
/// AND the error for `-O2` with `--emit tir` names the flag and shows the usage of `build`
///
/// A wrong command line exits 2, and a broken flag rule names the flag with `build`'s usage.
#[test]
fn sisu_should_exit_2_with_a_usage_error_when_the_command_line_is_wrong() {
    assert_usage_errors(&[
        &["bogus"],
        &["build"],
        &["explain"],
        &["build", "a.sisu", "b.sisu"],
        &["check", "--emit", "ast", "a.sisu"],
        &["build", ".."],
    ]);
    let stderr = assert_usage_errors(&[&["build", "--emit", "tir", "-O2", "f.sisu"]]);
    assert!(
        stderr.starts_with(
            "error: `-O2` works only when building an executable or with `--emit ir`\n"
        ),
        "{stderr}"
    );
    assert!(stderr.contains("\nUsage: sisu build "), "{stderr}");
}

/// GIVEN `check` with no file, or with the arguments of another command
/// WHEN `sisu` runs
/// THEN it exits 2 with a usage error
///
/// A subcommand with too few arguments, or with the arguments of another one.
#[test]
fn check_should_exit_2_when_it_has_no_file_or_gets_the_arguments_of_another_command() {
    assert_usage_errors(&[&["check"], &["check", "tir", "f.sisu"]]);
}

/// GIVEN the flag `--version` or `-V`
/// WHEN `sisu` runs
/// THEN it exits 0, stdout is `sisu` and the package version, and stderr is empty
///
/// `--version` and `-V` print the name and the version, and nothing else.
#[test]
fn version_flags_should_print_the_name_and_the_version_and_nothing_else() {
    for flag in ["--version", "-V"] {
        let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
            .arg(flag)
            .output()
            .expect("sisu starts");
        assert_eq!(out.status.code(), Some(0), "{flag}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            concat!("sisu ", env!("CARGO_PKG_VERSION"), "\n"),
            "{flag}"
        );
        assert_eq!(String::from_utf8_lossy(&out.stderr), "", "{flag}");
    }
}

/// GIVEN the flags `--version --verbose` or `-vV`
/// WHEN `sisu` runs
/// THEN it exits 0 and prints four lines: the name and version, the commit, the host and the LLVM
/// version
///
/// `--version --verbose` adds the commit, the host and the LLVM version; each line is checked
/// by shape, since the values change with the checkout and the machine.
#[test]
fn verbose_version_should_print_name_commit_host_and_llvm_version_on_four_lines() {
    for args in [&["--version", "--verbose"][..], &["-vV"]] {
        let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
            .args(args)
            .output()
            .expect("sisu starts");
        assert_eq!(out.status.code(), Some(0), "{args:?}");
        let stdout = String::from_utf8_lossy(&out.stdout);
        let lines: Vec<&str> = stdout.lines().collect();
        assert_eq!(lines.len(), 4, "{args:?}: {stdout}");
        assert_eq!(
            lines[0],
            concat!("sisu ", env!("CARGO_PKG_VERSION")),
            "{args:?}"
        );
        let commit = lines[1]
            .strip_prefix("commit: ")
            .unwrap_or_else(|| panic!("{args:?}: {stdout}"));
        assert!(
            commit == "unknown"
                || (commit.len() >= 7 && commit.bytes().all(|b| b.is_ascii_hexdigit())),
            "{args:?}: {stdout}"
        );
        let host = lines[2]
            .strip_prefix("host: ")
            .unwrap_or_else(|| panic!("{args:?}: {stdout}"));
        assert!(host.matches('-').count() >= 2, "{args:?}: {stdout}");
        let llvm = lines[3]
            .strip_prefix("llvm: 23.")
            .unwrap_or_else(|| panic!("{args:?}: {stdout}"));
        let numbers: Vec<&str> = llvm.split('.').collect();
        assert!(
            numbers.len() == 2
                && numbers
                    .iter()
                    .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())),
            "{args:?}: {stdout}"
        );
    }
}

/// GIVEN `-v` alone, with `check`, or `-V` with a subcommand
/// WHEN `sisu` runs
/// THEN it exits 2 with a usage error
///
/// `--verbose` means something only with `--version`; `--version` takes no subcommand.
#[test]
fn verbose_should_exit_2_when_it_does_not_go_with_version() {
    assert_usage_errors(&[
        &["-v"],
        &["check", "-v", "f.sisu"],
        &["-V", "build", "a.sisu"],
    ]);
}

/// Runs `sisu` with each of `cases` in the target tmp dir, and checks that each is a usage
/// error: clap's error on stderr, nothing on stdout, and exit 2. Returns the last stderr.
fn assert_usage_errors(cases: &[&[&str]]) -> String {
    let mut stderr = String::new();
    for args in cases {
        let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
            .current_dir(env!("CARGO_TARGET_TMPDIR"))
            .args(*args)
            .output()
            .expect("sisu starts");
        stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        assert_eq!(out.status.code(), Some(2), "{args:?}: {stderr}");
        assert_eq!(String::from_utf8_lossy(&out.stdout), "", "{args:?}");
        assert!(stderr.starts_with("error: "), "{args:?}: {stderr}");
    }
    stderr
}

/// GIVEN `--codegen-units` with 0, with 65, and with `--emit mir`
/// WHEN `sisu build` runs
/// THEN it exits 2 with a usage error that names `--codegen-units`
/// AND the error for `--emit mir` says that the flag works only when building an executable or
/// with `--emit ir` or `--emit ir-raw`
#[test]
fn codegen_units_should_be_a_usage_error_out_of_range_or_without_codegen() {
    for count in ["0", "65"] {
        let stderr = assert_usage_errors(&[&["build", "--codegen-units", count, "f.sisu"]]);
        assert!(stderr.contains("--codegen-units"), "{count}: {stderr}");
    }
    let stderr =
        assert_usage_errors(&[&["build", "--emit", "mir", "--codegen-units", "2", "f.sisu"]]);
    assert!(
        stderr.starts_with(
            "error: `--codegen-units` works only when building an executable or with `--emit ir` \
             or `--emit ir-raw`\n"
        ),
        "{stderr}"
    );
}

/// GIVEN a function `one` and a `main` that calls it
/// WHEN `sisu run --codegen-units 2 -e <program>` runs it
/// THEN the program's output is on stdout and the exit code is 0
#[test]
fn run_should_take_codegen_units() {
    let code = "fn one() -> i64 {\n    1\n}\n\nfn main() {\n    print(one() + 1)\n}\n";
    let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .current_dir(env!("CARGO_TARGET_TMPDIR"))
        .args(["run", "--no-cache", "--codegen-units", "2", "-e", code])
        .output()
        .expect("sisu starts");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert_eq!(String::from_utf8_lossy(&out.stdout), "2\n", "{stderr}");
}

/// GIVEN two call sites converting prelude `exchange` to `(mut i64, move i64) -> i64`
/// WHEN `sisu run --codegen-units 2 -e <program>` builds and runs it
/// THEN it links cleanly and swaps values at both sites
#[test]
fn exchange_as_function_value_should_link_across_cgus() {
    let code = "\
fn swap_first(mut a: i64, b: i64) -> i64 {
    let f: (mut i64, move i64) -> i64 = exchange
    f(mut a, b)
}

fn swap_second(mut a: i64, b: i64) -> i64 {
    let g: (mut i64, move i64) -> i64 = exchange
    g(mut a, b)
}

fn main() {
    let mut x = 1
    let mut y = 2
    let old_x = swap_first(mut x, 10)
    let old_y = swap_second(mut y, 20)
    print(old_x)
    print(x)
    print(old_y)
    print(y)
}
";
    let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .current_dir(env!("CARGO_TARGET_TMPDIR"))
        .args(["run", "--no-cache", "--codegen-units", "2", "-e", code])
        .output()
        .expect("sisu starts");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "1\n10\n2\n20\n",
        "{stderr}"
    );
}

/// GIVEN written `Display.to_string` and mixed borrowed/owned `Eq.eq` that consume a counted
/// parameter
/// WHEN `sisu run --codegen-units 2 -e <program>` builds and runs it
/// THEN both `.borrow` adapters are pinned, link cleanly across units, and print the expected
/// output
#[test]
fn borrow_adapters_should_link_across_cgus() {
    let code = "\
struct Boxed: Display, Eq {
    name: string

    fn to_string(self) -> string {
        let mut xs: [Boxed] = []
        xs.push(self)
        xs[0].name
    }

    fn eq(self, other: Boxed) -> bool {
        let mut xs: [Boxed] = []
        xs.push(other)
        self.name == xs[0].name
    }
}

struct Wrap {
    b: Boxed
}

fn show_wrap(w: Wrap) {
    print(\"{w}\")
    print(\"{[w.b]}\")
}

fn eq_wraps(a: Wrap, b: Wrap) -> bool {
    a == b && [a.b] == [b.b]
}

fn main() {
    let w1 = Wrap(b: Boxed(name: \"hi!\"))
    let w2 = Wrap(b: Boxed(name: \"hi!\"))
    let w3 = Wrap(b: Boxed(name: \"hi?\"))
    show_wrap(w1)
    print(eq_wraps(w1, w2))
    print(eq_wraps(w1, w3))
}
";
    let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .current_dir(env!("CARGO_TARGET_TMPDIR"))
        .args(["run", "--no-cache", "--codegen-units", "2", "-e", code])
        .output()
        .expect("sisu starts");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "Wrap(b: hi!)\n[hi!]\ntrue\nfalse\n",
        "{stderr}"
    );
}

/// GIVEN `--rc-checks` with `explain`, `check`, a stage other than `ir`, no file or a repeat
/// WHEN `sisu` runs
/// THEN it exits 2 with a usage error
/// AND the error for `--emit tir` names `--rc-checks` and the commands that allow it
///
/// `--rc-checks` goes only with a build or IR, once.
#[test]
fn rc_checks_should_exit_2_when_the_command_cannot_use_it() {
    let cases: [&[&str]; 8] = [
        &["explain", "--rc-checks", "E0001"],
        &["build", "--rc-checks", "--emit", "tir", "f.sisu"],
        &["build", "--rc-checks", "--emit", "mir", "f.sisu"],
        &["build", "--rc-checks", "--emit", "tokens", "f.sisu"],
        &["check", "--rc-checks", "f.sisu"],
        &["build", "--emit", "ir", "--rc-checks"],
        &["check", "--rc-checks"],
        &["build", "--rc-checks", "--rc-checks", "f.sisu"],
    ];
    assert_usage_errors(&cases);
    let stderr = assert_usage_errors(&[&["build", "--rc-checks", "--emit", "tir", "f.sisu"]]);
    assert!(
        stderr.starts_with(
            "error: `--rc-checks` works only when building an executable or with `--emit ir` or \
             `--emit ir-raw`\n"
        ),
        "{stderr}"
    );
}

/// GIVEN a program that prints 1
/// WHEN it is built with `--emit ir-raw` or `--emit ir`, with and without `--rc-checks`
/// THEN the IR calls `@sisu_rc_check_exit` with the flag, and does not call it without the flag
///
/// `--rc-checks` with `--emit ir-raw` and `--emit ir` prints the module with the count checks
/// built in, so a refactor can compare that IR too; without it, the module has none.
#[test]
fn emit_ir_should_contain_the_count_check_exit_function_only_with_rc_checks() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    fs::write(dir.join("emit_rc.sisu"), "fn main() {\n    print(1)\n}\n").expect("writes");
    let ir = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
            .current_dir(dir)
            .args(args)
            .arg("emit_rc.sisu")
            .output()
            .expect("sisu starts");
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    for args in [
        &["build", "--rc-checks", "--emit", "ir-raw"][..],
        &["build", "--rc-checks", "--emit", "ir"],
        &["build", "-O2", "--rc-checks", "--emit", "ir"],
    ] {
        assert!(ir(args).contains("@sisu_rc_check_exit"), "{args:?}");
    }
    assert!(!ir(&["build", "--emit", "ir-raw"]).contains("@sisu_rc_check_exit"));
}

/// GIVEN a program whose `main` prints `1 + 2`
/// WHEN it is built with `--emit ast`
/// THEN stdout is `(fn main () unit (block (call print (+ 1 2))))`
#[test]
fn emit_ast_should_print_each_function_as_an_s_expression() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    fs::write(
        dir.join("emit_ast.sisu"),
        "fn main() {\n    print(1 + 2)\n}\n",
    )
    .expect("writes");
    let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .current_dir(dir)
        .args(["build", "--emit", "ast", "emit_ast.sisu"])
        .output()
        .expect("sisu starts");
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "(fn main () unit (block (call print (+ 1 2))))\n"
    );
}

/// GIVEN a program whose `main` prints `5.min(3)`, one whose `main` prints `[1].contains(1)`, and
/// one that calls no prelude function
/// WHEN each is built with `--emit tir`
/// THEN the first holds `main` and the prelude's `i64.min`, and no other prelude function
/// AND the second holds `main` and the instance `[i64].contains`, and no other prelude function
/// AND the third holds `main` alone
#[test]
fn emit_tir_should_print_the_prelude_functions_that_the_program_reaches() {
    for (source, want) in [
        ("fn main() { print(5.min(3)) }", vec!["main", "i64.min"]),
        (
            "fn main() { print([1].contains(1)) }",
            vec!["main", "[i64].contains"],
        ),
        ("fn main() { print(5) }", vec!["main"]),
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
            .args(["build", "--emit", "tir", "-e", source])
            .output()
            .expect("sisu starts");
        assert!(out.status.success());
        let stdout = String::from_utf8_lossy(&out.stdout);
        let functions: Vec<_> = (stdout.lines())
            .filter_map(|line| line.strip_prefix("(fn ")?.split_whitespace().next())
            .collect();
        assert_eq!(functions, want, "{source}");
    }
}

/// GIVEN a program that is `fn main() {}`, and one whose `main` prints `id(1)` for a generic `id`
/// WHEN each is built with `--emit tir`
/// THEN the first line of the output is `// mono: fast path` for the first program
/// AND it is `// mono: instantiated` for the second
/// AND the exit code is 0 for both
#[test]
fn emit_tir_should_say_which_path_mono_took() {
    for (source, want) in [
        ("fn main() {}", "// mono: fast path"),
        (
            "fn id<T>(x: T) -> T { x }\nfn main() {\n    print(id(1))\n}",
            "// mono: instantiated",
        ),
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
            .args(["build", "--emit", "tir", "-e", source])
            .output()
            .expect("sisu starts");
        assert!(out.status.success());
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert_eq!(stdout.lines().next(), Some(want), "{source}");
    }
}

/// GIVEN a program whose `main` prints `[1].contains(1)`
/// WHEN it is built with `--emit mir`
/// THEN `main` holds `call [i64].contains(_, 1)`, and the output holds the instance, whose
/// `self` is borrowed and whose body compares the elements with `==`
#[test]
fn emit_mir_should_show_the_prelude_functions_a_program_reaches() {
    let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .args([
            "build",
            "--emit",
            "mir",
            "-e",
            "fn main() { print([1].contains(1)) }",
        ])
        .output()
        .expect("sisu starts");
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("call [i64].contains(_0, 1)"), "{stdout}");
    assert!(
        stdout.contains("fn [i64].contains(self#0: borrow [i64], x#1: i64) -> bool {"),
        "{stdout}"
    );
    assert!(stdout.contains(" == "), "{stdout}");
}

/// GIVEN a program that runs `x += 2` on a mutable variable
/// WHEN it is built with `--emit ast`
/// THEN the output has the node `(+= x 2)` and no `=` node
#[test]
fn emit_ast_should_keep_a_compound_assignment_as_one_node() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    fs::write(
        dir.join("emit_ast_compound.sisu"),
        "fn main() {\n    let mut x = 1\n    x += 2\n}\n",
    )
    .expect("writes");
    let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .current_dir(dir)
        .args(["build", "--emit", "ast", "emit_ast_compound.sisu"])
        .output()
        .expect("sisu starts");
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "(fn main () unit (block (let mut x 1) (+= x 2)))\n"
    );
}

/// GIVEN a struct and a `main` with a `let mut` variable
/// WHEN it is built with `--emit ast` and with `--emit tir`
/// THEN both outputs print `mut` for the variable, and the TIR numbers the variable
/// as `x#0`
#[test]
fn emit_ast_and_tir_should_print_mut_for_mutable_variables_and_fields() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    fs::write(
        dir.join("emit_mut.sisu"),
        "struct _P {\n    name: i64\n    hp: i64\n}\nfn main() {\n    let mut x = 1\n    x = 2\n    print(x)\n}\n",
    )
    .expect("writes");
    let emit = |what: &str| {
        let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
            .current_dir(dir)
            .args(["build", "--emit", what, "emit_mut.sisu"])
            .output()
            .expect("sisu starts");
        assert!(out.status.success());
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    assert_eq!(
        emit("ast"),
        "(struct _P (name i64) (hp i64))\n(fn main () unit (block (let mut x 1) (= x 2) (call print x)))\n"
    );
    assert_eq!(
        emit("tir"),
        "// mono: fast path\n(struct _P (name i64) (hp i64))\n(fn main () unit (block (let mut x#0 1) (= x#0 2) (print x#0)))\n"
    );
}

/// GIVEN a source that holds `let x = 1` at the top level
/// WHEN it is built with `--emit ast`
/// THEN the exit code is 1 and the first diagnostic is the error E0011 at 1:1 of the file
#[test]
fn emit_ast_should_exit_1_with_e0011_when_a_top_level_item_is_a_let() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    fs::write(dir.join("parse_error_exits_1.sisu"), "let x = 1\n").expect("writes");
    let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .current_dir(dir)
        .args(["build", "--emit", "ast", "parse_error_exits_1.sisu"])
        .output()
        .expect("sisu starts");
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(at_severity(&stderr, "error") == Some(0), "{stderr}");
    assert!(
        stderr.contains(
            "error[E0011]: expected `fn`, `class`, `struct`, `enum`, `interface`, `extend`, `const` or `type`, found `let`\n --> parse_error_exits_1.sisu:1:1"
        ),
        "{stderr}"
    );
}

/// The offset of the first diagnostic header of `severity` in `stderr`, with or without a code.
fn at_severity(stderr: &str, severity: &str) -> Option<usize> {
    [format!("{severity}["), format!("{severity}:")]
        .iter()
        .filter_map(|header| stderr.find(header.as_str()))
        .min()
}

/// Runs `sisu <flags> <name>.sisu` on `source`, saved as `<name>.sisu` in the target tmp dir.
fn run_on(name: &str, source: &str, flags: &[&str]) -> Output {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let file = format!("{name}.sisu");
    fs::write(dir.join(&file), source).expect("writes");
    Command::new(env!("CARGO_BIN_EXE_sisu"))
        .current_dir(dir)
        .args(flags)
        .arg(&file)
        .output()
        .expect("sisu starts")
}

/// Runs `sisu check` on `source`, saved as `<name>.sisu` in the target tmp dir.
fn check(name: &str, source: &str) -> Output {
    run_on(name, source, &["check"])
}

/// GIVEN a valid file
/// WHEN `sisu check` runs on it
/// THEN it exits 0 and stderr is empty
#[test]
fn check_should_exit_0_with_no_output_when_the_file_is_valid() {
    let out = check("check_valid_file", "fn main() {\n    print(1)\n}\n");
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&out.stderr), "");
}

/// GIVEN a `let mut` that copies `xs[<CR>0]`, a place with a lone carriage return, and a write to
/// the copy that nothing reads
/// WHEN `sisu check` runs on it
/// THEN stderr has W0016 that names only the root `xs`, and holds the place nowhere in the text
///
/// A carriage return in a message would move the cursor of a terminal, as a tab does.
#[test]
fn check_should_name_only_the_root_of_a_copied_place_with_a_carriage_return() {
    let source = "struct A { b: i64 }\nfn main() {\n    let xs = [A(b: 1)]\n    let mut a = xs[\r0]\n    a.b = 2\n    print(xs[0].b)\n}\n";
    let out = check("check_copy_place_with_a_carriage_return", source);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert!(stderr.contains("W0016"), "{stderr}");
    assert!(
        stderr.contains("copy of a part of `xs`"),
        "the message should name only the root: {stderr}"
    );
    assert!(!stderr.contains("`xs[\r"), "{stderr}");
}

/// GIVEN `tests/run/generic_bounded_listed_conformance.sisu`, a generic conformance demo
/// WHEN `sisu check` runs on it
/// THEN it exits 0 and stderr is empty
///
/// A run case accepts warnings, so this test shows that the demo builds with none.
#[test]
fn check_should_print_nothing_for_the_generics_demo() {
    let out = check(
        "check_generics_demo",
        include_str!("run/generic_bounded_listed_conformance.sisu"),
    );
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&out.stderr), "");
}

/// GIVEN a file with an unused `let mut` and an unknown name
/// WHEN `sisu check` runs on it
/// THEN it exits 1 and the warning comes before the error on stderr
#[test]
fn check_should_print_the_warning_before_the_error_and_exit_1_when_the_file_has_both() {
    let out = check(
        "check_warning_and_error_exits_1",
        "fn f() { let mut x = 0 }\nfn main() { print(missing) }\n",
    );
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    let warning = at_severity(&stderr, "warning").expect("a warning");
    let error = at_severity(&stderr, "error").expect("an error");
    assert!(warning < error, "{stderr}");
}

/// GIVEN the code `E0001` written as `E0001` and as `e0001`
/// WHEN `sisu explain` runs
/// THEN it exits 0, stdout is the page `docs/diagnostics/E0001.md`, and stderr is empty
#[test]
fn explain_should_print_the_page_of_a_code_in_either_case() {
    let expected = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/diagnostics/E0001.md"
    ))
    .expect("reads the explanation");
    for code in ["E0001", "e0001"] {
        let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
            .args(["explain", code])
            .output()
            .expect("sisu starts");
        assert_eq!(out.status.code(), Some(0), "{code}");
        assert_eq!(String::from_utf8_lossy(&out.stdout), expected, "{code}");
        assert_eq!(String::from_utf8_lossy(&out.stderr), "", "{code}");
    }
}

/// GIVEN the retired codes `E0012` and `E0014`, each written in upper and in lower case
/// WHEN `sisu explain` runs
/// THEN it exits 0 and stdout has a line that starts with `Status: retired`
///
/// A retired code's page is still served, in either case, and says it is retired.
#[test]
fn explain_should_print_the_page_of_a_retired_code_with_its_status() {
    for code in ["E0012", "e0012", "E0014", "e0014"] {
        let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
            .args(["explain", code])
            .output()
            .expect("sisu starts");
        assert_eq!(out.status.code(), Some(0), "{code}");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.lines().any(|l| l.starts_with("Status: retired")),
            "{code}: {stdout}"
        );
    }
}

/// GIVEN the code `E9999`, which does not exist
/// WHEN `sisu explain` runs
/// THEN it exits 1, stdout is empty, and stderr says the code is unknown
#[test]
fn explain_should_exit_1_with_an_error_when_the_code_is_unknown() {
    let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .args(["explain", "E9999"])
        .output()
        .expect("sisu starts");
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "sisu: unknown diagnostic code `E9999`\n"
    );
}

/// GIVEN a path whose directory does not exist
/// WHEN `sisu check` and `sisu run` run on it
/// THEN each exits 1 and stderr says `sisu: cannot read` with the path
#[test]
fn check_and_run_should_exit_1_when_the_input_file_cannot_be_read() {
    for command in ["check", "run"] {
        let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
            .current_dir(env!("CARGO_TARGET_TMPDIR"))
            .args([command, "no_such_dir/unreadable_input_exits_1.sisu"])
            .output()
            .expect("sisu starts");
        assert_eq!(out.status.code(), Some(1), "{command}");
        assert!(
            String::from_utf8_lossy(&out.stderr)
                .starts_with("sisu: cannot read no_such_dir/unreadable_input_exits_1.sisu: "),
            "{command}"
        );
    }
}

/// GIVEN a sparse file that is one byte over 1 GiB
/// WHEN `sisu check` runs on it
/// THEN it exits 1 and stderr says the file is larger than 1 GiB
#[test]
fn check_should_exit_1_when_the_input_file_is_larger_than_1_gib() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let name = "oversized_input_is_a_tool_error.sisu";
    let file = fs::File::create(dir.join(name)).expect("creates");
    // `MAX_SOURCE` plus 1; the constant is private to the crate. The file is sparse.
    file.set_len((1 << 30) + 1).expect("sets the length");
    let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .current_dir(dir)
        .args(["check", name])
        .output()
        .expect("sisu starts");
    fs::remove_file(dir.join(name)).expect("removes");
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        format!("sisu: cannot read {name}: the file is larger than 1 GiB\n")
    );
}

/// GIVEN a valid program sent through a pipe to `/dev/stdin`
/// WHEN `sisu check /dev/stdin` runs
/// THEN it exits 0 and stderr is empty
#[test]
fn check_should_exit_0_when_the_source_comes_from_a_pipe() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .args(["check", "/dev/stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("sisu starts");
    // Dropping the handle closes the pipe, so sisu sees the end of the source.
    child
        .stdin
        .take()
        .expect("stdin is piped")
        .write_all(b"fn main() {\n    print(1)\n}\n")
        .expect("writes");
    let out = child.wait_with_output().expect("sisu runs");
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&out.stderr), "");
}

/// Runs `sisu check` on a file named `name` that holds `bytes`; returns the exit code and
/// stderr.
fn check_bytes(name: &str, bytes: &[u8]) -> (Option<i32>, String) {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    fs::write(dir.join(name), bytes).expect("writes");
    let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .current_dir(dir)
        .args(["check", name])
        .output()
        .expect("sisu starts");
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stderr).into(),
    )
}

/// GIVEN a file with two non-ASCII characters on line 1 and an invalid byte on line 2
/// WHEN `sisu check` runs on it
/// THEN it exits 1 and reports E0072 at 2:12, a column that counts characters and not bytes
#[test]
fn check_should_report_e0072_at_the_character_column_when_line_two_is_not_utf8() {
    // Line 1 holds two non-ASCII chars on four bytes: the column counts chars, not bytes.
    let name = "invalid_utf8_line_two.sisu";
    let (code, stderr) = check_bytes(name, b"// \xc3\xa4\xc3\xa4\nfn main() {\xff}\n");
    assert_eq!(code, Some(1));
    assert!(
        stderr.starts_with(&format!(
            "error[E0072]: source is not valid UTF-8\n --> {name}:2:12\n"
        )),
        "{stderr}"
    );
}

/// GIVEN a file whose first byte is invalid UTF-8
/// WHEN `sisu check` runs on it
/// THEN it exits 1 and reports E0072 at 1:1
#[test]
fn check_should_report_e0072_at_1_1_when_the_file_starts_with_an_invalid_byte() {
    let name = "invalid_utf8_start.sisu";
    let (code, stderr) = check_bytes(name, b"\xff\nfn main() {}\n");
    assert_eq!(code, Some(1));
    assert!(
        stderr.starts_with(&format!(
            "error[E0072]: source is not valid UTF-8\n --> {name}:1:1\n"
        )),
        "{stderr}"
    );
}

/// GIVEN a file that ends in the first two bytes of a three-byte character
/// WHEN `sisu check` runs on it
/// THEN it exits 1 and reports E0072 at 2:1
#[test]
fn check_should_report_e0072_at_the_start_of_a_truncated_character_at_the_end_of_the_file() {
    // `\xe2\x82` starts the three-byte `€` and stops.
    let name = "invalid_utf8_truncated.sisu";
    let (code, stderr) = check_bytes(name, b"fn main() {}\n\xe2\x82");
    assert_eq!(code, Some(1));
    assert!(
        stderr.starts_with(&format!(
            "error[E0072]: source is not valid UTF-8\n --> {name}:2:1\n"
        )),
        "{stderr}"
    );
}

/// GIVEN files with CRLF line breaks and an invalid byte after two breaks, and right after one
/// break
/// WHEN `sisu check` runs on them
/// THEN it reports E0072 at 3:3 for the first file and at 2:1 for the second
#[test]
fn check_should_count_each_crlf_as_one_line_when_it_reports_invalid_utf8() {
    let (name, name_start) = ("invalid_utf8_crlf.sisu", "invalid_utf8_crlf_start.sisu");
    let (code, stderr) = check_bytes(name, b"a\r\nb\r\nxy\xff\r\n");
    assert_eq!(code, Some(1));
    assert!(
        stderr.starts_with(&format!(
            "error[E0072]: source is not valid UTF-8\n --> {name}:3:3\n"
        )),
        "{stderr}"
    );
    // The bad byte is the first of its line, right after the break.
    let (_, stderr) = check_bytes(name_start, b"a\r\n\xff\r\n");
    assert!(
        stderr.starts_with(&format!(
            "error[E0072]: source is not valid UTF-8\n --> {name_start}:2:1\n"
        )),
        "{stderr}"
    );
}

/// GIVEN a file with the bytes of the surrogate U+D800 after `xy` on line 2
/// WHEN `sisu check` runs on it
/// THEN it exits 1 and reports E0072 at 2:3
#[test]
fn check_should_report_e0072_at_the_first_byte_of_an_encoded_surrogate() {
    // `\xed\xa0\x80` would be U+D800, which UTF-8 does not allow.
    let name = "invalid_utf8_surrogate.sisu";
    let (code, stderr) = check_bytes(name, b"a\nxy\xed\xa0\x80\n");
    assert_eq!(code, Some(1));
    assert!(
        stderr.starts_with(&format!(
            "error[E0072]: source is not valid UTF-8\n --> {name}:2:3\n"
        )),
        "{stderr}"
    );
}

/// GIVEN the program `loops.sisu`, which declares a `let mut` inside a loop body
/// WHEN it is built with `--emit ir`
/// THEN the module before `always-inline,mem2reg` has an `alloca` and the module after it has none
#[test]
fn emit_ir_should_show_allocas_before_mem2reg_and_none_after() {
    // `loops.sisu` declares `let mut sq` inside the loop body: its `alloca` must still sit in the
    // entry block, or `mem2reg` leaves it in place.
    let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/run"))
        .args(["build", "--emit", "ir", "loops.sisu"])
        .output()
        .expect("sisu starts");
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let (before, after) = ir_sections(&stdout);
    assert!(before.contains("alloca"), "{before}");
    assert!(!after.contains("alloca"), "{after}");
}

/// Splits `--emit ir` output into the modules before and after `always-inline,mem2reg`, and
/// checks that each defines `main`.
fn ir_sections(stdout: &str) -> (&str, &str) {
    let before = stdout
        .strip_prefix("; before always-inline,mem2reg\n")
        .unwrap_or_else(|| panic!("no `; before always-inline,mem2reg` header in\n{stdout}"));
    let (before, after) = before
        .split_once("\n; after always-inline,mem2reg\n")
        .unwrap_or_else(|| panic!("no `; after always-inline,mem2reg` line in\n{stdout}"));
    for section in [before, after] {
        assert!(
            section.contains("define internal void @sisu.main()"),
            "{section}"
        );
    }
    (before, after)
}

/// GIVEN a program that assigns to an immutable variable
/// WHEN it is built with `--emit ir`
/// THEN it exits 1, stderr starts with the error E0001, and stdout is empty
#[test]
fn emit_ir_should_exit_1_and_print_no_ir_when_the_program_has_an_error() {
    let out = run_on(
        "emit_ir_error_prints_no_ir",
        "fn main() {\n    let n = 0\n    n = 1\n}\n",
        &["build", "--emit", "ir"],
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).starts_with("error[E0001]: cannot assign to `n`"));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
}

/// GIVEN a program with a `let mut` variable that is never reassigned
/// WHEN it is built with `--emit ir`
/// THEN it exits 0, stderr starts with the warning W0002, and stdout holds both IR sections
#[test]
fn emit_ir_should_print_the_ir_and_the_warning_when_the_program_has_only_a_warning() {
    let out = run_on(
        "emit_ir_warning_still_prints_ir",
        "fn main() {\n    let mut count = 0\n    print(count)\n}\n",
        &["build", "--emit", "ir"],
    );
    assert_eq!(out.status.code(), Some(0));
    assert!(
        String::from_utf8_lossy(&out.stderr)
            .starts_with("warning[W0002]: `count` is never reassigned")
    );
    ir_sections(&String::from_utf8_lossy(&out.stdout));
}

/// GIVEN a program with a redundant semicolon
/// WHEN it is built with `--emit tokens` and with `--emit ast`
/// THEN each run exits 0, stderr starts with the warning W0007, and stdout has the stage's output
///
/// A warning does not stop `--emit tokens` or `--emit ast`, as it does not stop `check`.
#[test]
fn emit_tokens_and_ast_should_print_and_exit_0_when_the_program_has_a_warning() {
    for (stage, first) in [("tokens", "1:1 Fn fn\n"), ("ast", "(fn main ")] {
        let out = run_on(
            "emit_with_a_redundant_semicolon_still_prints",
            "fn main() {\n    print(1);\n}\n",
            &["build", "--emit", stage],
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(0), "{stage}: {stderr}");
        assert!(stderr.starts_with("warning[W0007]"), "{stage}: {stderr}");
        assert!(
            String::from_utf8_lossy(&out.stdout).starts_with(first),
            "{stage}"
        );
    }
}

/// GIVEN a program with a `while` loop over a mutable counter
/// WHEN it is built with `--emit tir`
/// THEN stdout shows the loop as `loop`, with an `if` whose else branch is a `break`
#[test]
fn emit_tir_should_print_a_while_loop_as_a_loop_with_a_break() {
    let out = run_on(
        "emit_tir",
        "fn main() {\n    let mut i = 0\n    while i < 2 {\n        i = i + 1\n    }\n}\n",
        &["build", "--emit", "tir"],
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "// mono: fast path\n(fn main () unit (block (let mut i#0 0) (loop (block (if (< i#0 2) (block (= i#0 (+ i#0 1))) (block (break)))))))\n"
    );
}

/// GIVEN a function that returns its array parameter
/// WHEN it is built with `--emit mir`
/// THEN stdout has the line `= move xs#0`
#[test]
fn emit_mir_should_show_a_move_when_a_function_returns_its_parameter() {
    let out = run_on(
        "emit_mir_shows_moves",
        "fn _f(xs: [i64]) -> [i64] { xs }\nfn main() {}\n",
        &["build", "--emit", "mir"],
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("= move xs#0"));
}

/// GIVEN a function that unwraps its `string??` parameter with two `if let`s
/// WHEN it is built with `--emit mir`
/// THEN `f` has two `as some` lines, one per layer, each a borrow, and no copy or retain
///
/// Each `if let` takes one layer, and a borrowed parameter's layers are borrowed, not retained.
#[test]
fn emit_mir_should_borrow_each_layer_of_a_nested_optional_parameter() {
    let out = run_on(
        "emit_mir_nested_optional",
        "fn f(x: string??) -> i64 {\n    if let y = x {\n        if let z = y {\n            return z.len()\n        }\n    }\n    0\n}\nfn main() {\n    print(f(None))\n}\n",
        &["build", "--emit", "mir"],
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let f = stdout
        .split("\nfn ")
        .find(|f| f.starts_with("fn f(") || f.starts_with("f("))
        .unwrap_or_else(|| panic!("`f` should be printed: {stdout}"));
    let layers: Vec<&str> = f.lines().filter(|l| l.contains(" as some)")).collect();
    assert_eq!(layers.len(), 2, "{f}");
    assert!(layers.iter().all(|l| l.contains("= borrow (")), "{f}");
    assert!(!f.contains("copy") && !f.contains("retain"), "{f}");
}

/// GIVEN a program with an enum, a `match` and a `main`
/// WHEN it is built with `--emit mir`
/// THEN stdout has the function `main` and the block `bb0:`
///
/// `--emit mir` prints every function's blocks.
#[test]
fn emit_mir_should_print_the_blocks_of_each_function() {
    let out = run_on(
        "emit_mir",
        "enum E {\n    A(string)\n    B\n}\n\nfn name(e: E) -> string {\n    match e {\n        A(s) => s\n        B => \"b\"\n    }\n}\n\nfn main() {\n    print(name(E.A(\"a\")))\n    print(name(E.B))\n}\n",
        &["build", "--emit", "mir"],
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("fn main(") && stdout.contains("bb0:"),
        "{stdout}"
    );
}

/// GIVEN the stage name `bogus`
/// WHEN `sisu build --emit bogus` runs
/// THEN it exits 2 and the error lists the stages `tokens, ast, tir, mir, ir, ir-raw`
///
/// A stage `--emit` does not know is a usage error, and clap's error lists `mir` among the stages.
#[test]
fn emit_should_list_mir_among_the_possible_stages_when_the_stage_is_unknown() {
    let stderr = assert_usage_errors(&[&["build", "--emit", "bogus", "f.sisu"]]);
    assert!(
        stderr.contains("[possible values: tokens, ast, tir, mir, ir, ir-raw]"),
        "{stderr}"
    );
}

/// GIVEN a program that assigns to an immutable variable
/// WHEN it is built with `--emit tir`, with `--emit mir`, and with `--format json --emit tir`
/// THEN each run exits 1, stderr starts with the error E0001 in the format asked for, and stdout is
/// empty
#[test]
fn emit_should_print_nothing_on_stdout_when_the_program_has_an_error() {
    let flags: [(&[&str], &str); 3] = [
        (&["build", "--emit", "tir"], "error[E0001]: "),
        (&["build", "--emit", "mir"], "error[E0001]: "),
        (
            &["build", "--format", "json", "--emit", "tir"],
            r#"{"version":1,"kind":"diagnostic","code":"E0001","#,
        ),
    ];
    for (flags, first) in flags {
        let out = run_on(
            "emit_with_an_error_prints_nothing_on_stdout",
            "fn main() {\n    let n = 0\n    n = 1\n}\n",
            flags,
        );
        assert_eq!(out.status.code(), Some(1), "{flags:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.starts_with(first), "{flags:?}: {stderr}");
        assert_eq!(String::from_utf8_lossy(&out.stdout), "", "{flags:?}");
    }
}

/// GIVEN a valid program
/// WHEN it is built with each `--emit` stage, in text format and in JSON format
/// THEN stdout is the same in both formats, and stderr holds only the JSON summary in JSON format
///
/// On a valid file, `--format json` leaves stdout as text has it, and stderr holds only the
/// summary.
#[test]
fn json_format_should_not_change_the_emitted_stage_on_stdout() {
    for stage in ["tokens", "ast", "tir", "mir", "ir", "ir-raw"] {
        let text = run_on(
            "json_emit_keeps_stdout",
            SQUARE,
            &["build", "--emit", stage],
        );
        let json = run_on(
            "json_emit_keeps_stdout",
            SQUARE,
            &["build", "--format", "json", "--emit", stage],
        );
        for out in [&text, &json] {
            assert_eq!(
                out.status.code(),
                Some(0),
                "{stage}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        assert!(!text.stdout.is_empty(), "{stage}");
        assert_eq!(json.stdout, text.stdout, "{stage}");
        assert_eq!(String::from_utf8_lossy(&text.stderr), "", "{stage}");
        assert_eq!(
            String::from_utf8_lossy(&json.stderr),
            format!("{CLEAN_SUMMARY}\n"),
            "{stage}"
        );
    }
}

const FIB: &str = "fn fib(n: i64) -> i64 {\n    if n < 2 { n } else { fib(n - 1) + fib(n - 2) }\n}\n\nfn main() {\n    print(fib(30))\n}\n";

/// GIVEN `-O2` with `explain`, `check`, a stage other than `ir`, no file or a repeat
/// WHEN `sisu` runs
/// THEN it exits 2 with a usage error
#[test]
fn o2_should_exit_2_when_the_command_or_the_stage_does_not_allow_it() {
    let cases: [&[&str]; 13] = [
        &["explain", "-O2", "E0001"],
        &["build", "-O2", "--emit", "mir", "f.sisu"],
        &["explain", "E0001", "-O2"],
        &["check", "-O2", "f.sisu"],
        &["build", "-O2", "--emit", "tokens", "f.sisu"],
        &["build", "-O2", "--emit", "ast", "f.sisu"],
        &["build", "-O2", "--emit", "tir", "f.sisu"],
        &["build", "-O2", "--emit", "ir-raw", "f.sisu"],
        &["check", "f.sisu", "-O2"],
        &["build", "-O2", "-O2", "f.sisu", "-o", "out"],
        &["build", "--emit", "ir", "-O2"],
        &["check", "-O2"],
        &["build", "--emit", "ir-raw", "-O2"],
    ];
    assert_usage_errors(&cases);
}

/// GIVEN `-O3` with `-O2`, `check` or `--emit ir-raw`, or `--linker` with `check`, `--emit`, a
/// repeat
/// or an unknown linker
/// WHEN `sisu` runs
/// THEN it exits 2 with a usage error
/// AND the error for `--linker` with `--emit ir` says the flag works only when building an
/// executable
///
/// `-O3` takes `-O2`'s place, once, and `--linker` goes with a build only, once.
#[test]
fn o3_and_linker_should_exit_2_when_the_command_does_not_allow_them() {
    let cases: [&[&str]; 9] = [
        &["build", "-O2", "-O3", "f.sisu", "-o", "out"],
        &["build", "-O3", "-O2", "f.sisu", "-o", "out"],
        &["check", "-O3", "f.sisu"],
        &["build", "-O3", "--emit", "ir-raw", "f.sisu"],
        &["build", "--linker", "lld", "--emit", "ir", "f.sisu"],
        &["check", "--linker", "lld", "f.sisu"],
        &[
            "build", "--linker", "lld", "--linker", "lld", "f.sisu", "-o", "out",
        ],
        &["build", "--linker", "ld.lld", "f.sisu", "-o", "out"],
        &["build", "--linker"],
    ];
    assert_usage_errors(&cases);
    let stderr = assert_usage_errors(&[&["build", "--linker", "lld", "--emit", "ir", "f.sisu"]]);
    assert!(
        stderr.starts_with("error: `--linker` works only when building an executable\n"),
        "{stderr}"
    );
}

/// GIVEN `--allocator` with an unknown allocator, with `check`, with a repeat or with `--emit ir`
/// WHEN `sisu` runs
/// THEN it exits 2 with a usage error
/// AND the unknown-allocator error names `mimalloc` and `system`, and the `--emit ir` error says
/// the
/// flag works only when building an executable
///
/// `--allocator` names one of the two runtimes, and goes with a build only, once: neither
/// runtime changes the emitted IR, so even the default, `mimalloc`, is refused with `--emit`.
#[test]
fn allocator_should_exit_2_unless_the_command_builds_an_executable() {
    let stderr = assert_usage_errors(&[&["build", "--allocator", "glibc", "f.sisu", "-o", "out"]]);
    assert!(
        stderr.contains("mimalloc") && stderr.contains("system"),
        "{stderr}"
    );
    assert_usage_errors(&[
        &["check", "--allocator", "system", "f.sisu"],
        &[
            "build",
            "--allocator",
            "system",
            "--allocator",
            "system",
            "f.sisu",
            "-o",
            "out",
        ],
    ]);
    for allocator in ["mimalloc", "system"] {
        let stderr =
            assert_usage_errors(&[&["build", "--allocator", allocator, "--emit", "ir", "f.sisu"]]);
        assert!(
            stderr.starts_with("error: `--allocator` works only when building an executable\n"),
            "{allocator}: {stderr}"
        );
    }
}

/// GIVEN a program
/// WHEN `sisu <command> <flags>` runs on it
/// THEN it exits 2
/// AND stderr holds the message of the wrong use
///
/// The rows are the table of the scenario, and `--allocator system` with `--emit ir`: the
/// `--sanitize` text, not the `--allocator` text.
///
/// `--sanitize` selects the System allocator, so with `--emit` the `--sanitize` text shows and
/// not the `--allocator` text; with `--allocator mimalloc` the allocator text shows first.
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "on macOS the flag is refused before these checks"
)]
fn sanitize_should_exit_2_when_the_flags_do_not_allow_it() {
    const EXECUTABLE: &str = "`--sanitize` works only when building an executable";
    const SYSTEM: &str = "`--sanitize address` works only with `--allocator system`";
    for (args, message) in [
        (
            &["build", "--sanitize", "address", "--emit", "ir", "f.sisu"][..],
            EXECUTABLE,
        ),
        (
            &[
                "build",
                "--sanitize",
                "address",
                "--emit",
                "tokens",
                "f.sisu",
            ],
            EXECUTABLE,
        ),
        (
            &[
                "build",
                "--sanitize",
                "address",
                "--allocator",
                "mimalloc",
                "f.sisu",
                "-o",
                "out",
            ],
            SYSTEM,
        ),
        (
            &[
                "run",
                "--sanitize",
                "address",
                "--allocator",
                "mimalloc",
                "f.sisu",
            ],
            SYSTEM,
        ),
        (
            &[
                "build",
                "--sanitize",
                "address",
                "--allocator",
                "mimalloc",
                "--emit",
                "ir",
                "f.sisu",
            ],
            SYSTEM,
        ),
        (
            &["build", "--sanitize", "thread", "f.sisu", "-o", "out"],
            "invalid value 'thread'",
        ),
        (
            &[
                "build",
                "--sanitize",
                "address",
                "--allocator",
                "system",
                "--emit",
                "ir",
                "f.sisu",
            ],
            EXECUTABLE,
        ),
    ] {
        let stderr = assert_usage_errors(&[args]);
        assert!(stderr.contains(message), "{args:?}: {stderr}");
    }
}

/// GIVEN a program
/// WHEN `sisu <command> --sanitize address` runs on macOS
/// THEN it exits 2
/// AND stderr holds `--sanitize address` works only on Linux
///
/// The command is `build` or `run`. A third row adds `--allocator mimalloc`. The Linux check comes
/// before the allocator check, so that row shows the Linux text.
#[test]
#[cfg_attr(
    not(target_os = "macos"),
    ignore = "only macOS refuses the flag; Linux accepts it"
)]
fn sanitize_should_exit_2_on_macos() {
    for args in [
        &["build", "--sanitize", "address", "f.sisu", "-o", "out"][..],
        &["run", "--sanitize", "address", "f.sisu"],
        &[
            "build",
            "--sanitize",
            "address",
            "--allocator",
            "mimalloc",
            "f.sisu",
            "-o",
            "out",
        ],
    ] {
        let stderr = assert_usage_errors(&[args]);
        assert!(
            stderr.contains("`--sanitize address` works only on Linux"),
            "{args:?}: {stderr}"
        );
    }
}

/// GIVEN `--sanitize address` twice, `--sanitize` with no value, and `check --sanitize address`
/// WHEN `sisu` runs
/// THEN it exits 2 with a usage error
#[test]
fn sanitize_should_exit_2_for_a_repeat_a_missing_value_or_check() {
    assert_usage_errors(&[
        &[
            "build",
            "--sanitize",
            "address",
            "--sanitize",
            "address",
            "f.sisu",
            "-o",
            "out",
        ],
        &["build", "--sanitize"],
        &["check", "--sanitize", "address", "f.sisu"],
    ]);
}

/// GIVEN a program that computes `fib(30)`
/// WHEN it is built with `--emit ir-raw`
/// THEN LLVM parses the output into a module that verifies, and the output has no `; before` header
#[test]
fn emit_ir_raw_should_print_ir_that_the_llvm_parser_reads_and_verifies() {
    let out = run_on(
        "emit_ir_raw_parses_back",
        FIB,
        &["build", "--emit", "ir-raw"],
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let context = inkwell::context::Context::create();
    let module = context
        .create_module_from_ir(
            inkwell::memory_buffer::MemoryBuffer::create_from_memory_range_copy(&out.stdout, "raw"),
        )
        .unwrap_or_else(|e| panic!("{e}\n{}", String::from_utf8_lossy(&out.stdout)));
    module.verify().expect("the module verifies");
    assert!(!String::from_utf8_lossy(&out.stdout).contains("; before"));
}

/// GIVEN the program `loops.sisu`
/// WHEN it is built with `--emit ir-raw` and with `--emit ir`
/// THEN the raw output equals the section of the `ir` output before `mem2reg`
#[test]
fn emit_ir_raw_should_equal_the_before_section_of_emit_ir() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/run");
    let emit = |stage| {
        let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
            .current_dir(dir)
            .args(["build", "--emit", stage, "loops.sisu"])
            .output()
            .expect("sisu starts");
        assert_eq!(out.status.code(), Some(0));
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let (ir, raw) = (emit("ir"), emit("ir-raw"));
    let (before, _) = ir_sections(&ir);
    assert_eq!(raw.trim_end(), before.trim_end());
}

const SQUARE: &str =
    "fn sq(n: i64) -> i64 {\n    n * n\n}\n\nfn main() {\n    print(sq(3) + 4)\n}\n";

/// GIVEN a program that calls a small function and prints the sum of the result and 4
/// WHEN it is built with `-O2 --emit ir`
/// THEN the output has `default<O2>` sections, the call is in the before section only, and the
/// after
/// section prints the constant 13 and holds the target's data layout and triple
#[test]
fn emit_ir_at_o2_should_inline_and_fold_a_call_in_the_after_section() {
    let out = run_on("emit_ir_o2", SQUARE, &["build", "-O2", "--emit", "ir"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.starts_with("; before default<O2>\n"), "{stdout}");
    let (before, after) = stdout
        .split_once("\n; after default<O2>\n")
        .unwrap_or_else(|| panic!("{stdout}"));
    // Only the O2 pipeline inlines and folds the call; mem2reg alone keeps it.
    assert!(before.contains("call i64 @sisu.sq(i64 3)"), "{before}");
    assert!(!after.contains("call i64 @sisu.sq"), "{after}");
    assert!(after.contains("@sisu_print_int(i64 13)"), "{after}");
    // The passes see the target's triple and data layout, as the object file does.
    for wanted in ["\ntarget datalayout = \"", "\ntarget triple = \""] {
        assert!(after.contains(wanted), "missing {wanted:?} in\n{after}");
    }
}

/// A loop that branches on a flag it never changes, which comes from input so that it does not
/// fold away.
const UNSWITCH: &str = "fn main() {\n    let loud = (read_line() ?? \"\") == \"loud\"\n\
                        let mut total = 0\n    for i in 0..1000 {\n\
                        if loud { print(i) } else { total += i }\n    }\n    print(total)\n}\n";

/// The loop latches in `ir`: branches to a block of the same function at or above the branch.
fn latches(ir: &str) -> usize {
    let mut blocks = HashSet::new();
    let mut latches = 0;
    for line in ir.lines() {
        if line.starts_with("define ") {
            blocks.clear();
        } else if let Some((label, _)) = line.split_once(':')
            && !line.starts_with([' ', ';'])
            && !label.contains(' ')
        {
            blocks.insert(format!("%{label}"));
        } else if line.trim_start().starts_with("br ") {
            latches += line
                .split("label ")
                .skip(1)
                .filter(|target| blocks.contains(target.split(',').next().unwrap_or_default()))
                .count();
        }
    }
    latches
}

/// GIVEN a loop that branches on a flag it never changes and does work on both sides
/// WHEN it is built with `-O2 --emit ir` and with `-O3 --emit ir`
/// THEN each output has the sections of its own pipeline, and the `-O3` output has more loops than
/// the
/// `-O2` output
///
/// Only `default<O3>` unswitches a loop whose branch does work on both sides: it splits the
/// loop into one per side, so the program has more loops than at `default<O2>`.
#[test]
fn emit_ir_at_o3_should_have_more_loops_than_at_o2_when_a_loop_can_unswitch() {
    let loops = |level: &str| {
        let out = run_on("emit_ir_o3", UNSWITCH, &["build", level, "--emit", "ir"]);
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        assert_eq!(out.status.code(), Some(0), "{stdout}");
        assert!(
            stdout.starts_with(&format!("; before default<{}>\n", &level[1..])),
            "{stdout}"
        );
        let (_, after) = stdout
            .split_once(&format!("\n; after default<{}>\n", &level[1..]))
            .unwrap_or_else(|| panic!("{stdout}"));
        latches(after)
    };
    let (o2, o3) = (loops("-O2"), loops("-O3"));
    assert!(o2 > 0, "no loop at -O2");
    assert!(o3 > o2, "-O3 has {o3} loops, -O2 {o2}");
}

/// GIVEN a nested loop that reads an array and may call `print`
/// WHEN it is built with `-O2 --emit ir`
/// THEN the before section calls `@sisu_panic_bounds` and the after section does not
///
/// A `print` that may never run does not make the loop reload the array's length: the
/// runtime's print functions write only memory the module cannot reach, so `-O2` proves
/// every `xs[i]` in range from the loop bound and drops both bounds checks.
#[test]
fn print_in_a_loop_should_not_keep_a_bounds_check_at_o2() {
    let source = "fn main() {\n    let xs = [1; 10_000]\n    let mut total = 0\n\
                  for _ in 0..1000 {\n        for i in 0..10_000 {\n\
                  if xs[i] == 0 { print(i) }\n            total += xs[i]\n        }\n    }\n\
                  print(total)\n}\n";
    let out = run_on("print_in_a_loop", source, &["build", "-O2", "--emit", "ir"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let (before, after) = stdout
        .split_once("\n; after default<O2>\n")
        .unwrap_or_else(|| panic!("{stdout}"));
    assert!(before.contains("call void @sisu_panic_bounds("), "{before}");
    assert!(!after.contains("call void @sisu_panic_bounds("), "{after}");
}

/// GIVEN a `for i in 0..=n` loop over constant bounds that sums its counter
/// WHEN it is built with `-O2 --emit ir`
/// THEN the after section prints the constant 55 and has no `with.overflow` call
///
/// A `for ..=` loop steps its counter only while it is below the end, so the step needs no
/// overflow check, and `-O2` folds a loop over constant bounds as it does over `..`.
#[test]
fn inclusive_for_loop_should_fold_to_a_constant_without_overflow_checks_at_o2() {
    let source = "fn main() {\n    let n = 10\n    let mut total = 0\n\
                  for i in 0..=n {\n        total += i\n    }\n    print(total)\n}\n";
    let out = run_on(
        "inclusive_for_folds",
        source,
        &["build", "-O2", "--emit", "ir"],
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let (_, after) = stdout
        .split_once("\n; after default<O2>\n")
        .unwrap_or_else(|| panic!("{stdout}"));
    assert!(after.contains("@sisu_print_int(i64 55)"), "{after}");
    assert!(!after.contains("with.overflow"), "{after}");
}

/// The JSON summary line of a run with no diagnostics.
const CLEAN_SUMMARY: &str =
    r#"{"version":1,"kind":"summary","errors":0,"warnings":0,"explanations":{}}"#;

/// GIVEN a path whose directory does not exist
/// WHEN `sisu check --format json` runs on it
/// THEN it exits 1 and stderr is a `tool_error` record followed by the clean summary
#[test]
fn check_with_json_format_should_report_an_unreadable_input_as_a_tool_error() {
    let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .current_dir(env!("CARGO_TARGET_TMPDIR"))
        .args(["check", "--format", "json", "no_such_dir/missing.sisu"])
        .output()
        .expect("sisu starts");
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        String::from_utf8_lossy(&out.stderr)
            .lines()
            .collect::<Vec<_>>(),
        [
            r#"{"version":1,"kind":"tool_error","message":"cannot read no_such_dir/missing.sisu: No such file or directory (os error 2)"}"#,
            CLEAN_SUMMARY
        ]
    );
}

/// GIVEN `--format` with no value, with the value `yaml`, or with `explain`
/// WHEN `sisu` runs
/// THEN it exits 2 with a usage error in text, also when `--format json` is in use
///
/// `--format` takes `text` or `json`, and never goes with `explain`. A usage error is clap's
/// text, also with `--format json`.
#[test]
fn format_flag_should_exit_2_with_clap_text_when_it_is_misused() {
    assert_usage_errors(&[
        &["check", "--format", "json"],
        &["check", "--format", "yaml", "a.sisu"],
        &["explain", "--format", "text", "E0001"],
        &["check", "--format"],
        &["build", "--emit", "tir", "--format"],
        &["build", "-O2", "--emit", "ir", "--format"],
        &["explain", "--format"],
    ]);
}

/// GIVEN a `PATH` whose `cc` writes two lines to stderr and exits 1
/// WHEN `sisu build --format json` runs
/// THEN it exits 1, every stderr line is JSON, and the last line is the summary
/// AND one `tool_error` holds the exit status and the two lines of `cc`
///
/// The test gives no `--linker`: `sisu` finds a missing linker before the compile, so the link
/// would not run.
#[test]
fn build_with_json_format_should_report_a_link_failure_as_one_tool_error() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    fs::write(dir.join("json_link_failure.sisu"), "fn main() {}\n").expect("writes");
    let failing_cc = scratch_path::failing_cc(
        "json_link_failure_path",
        "fake cc: the link fails\nfake cc: second line",
    );
    let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .current_dir(dir)
        .env("PATH", &failing_cc)
        .env_remove("COMPILER_PATH")
        .args([
            "build",
            "--format",
            "json",
            "json_link_failure.sisu",
            "-o",
            "json_link_failure_out",
        ])
        .output()
        .expect("sisu starts");
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    let lines: Vec<&str> = stderr.lines().collect();
    assert!(
        lines
            .iter()
            .all(|l| l.starts_with(r#"{"version":1,"kind":""#)),
        "{stderr}"
    );
    assert_eq!(lines.last(), Some(&CLEAN_SUMMARY), "{stderr}");
    let messages: Vec<String> = lines
        .iter()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).expect("each line is JSON"))
        .filter(|v| v["kind"] == "tool_error")
        .map(|v| v["message"].as_str().expect("a string message").to_string())
        .collect();
    let [message] = messages.as_slice() else {
        panic!("one tool error in {stderr}");
    };
    // cc's own stderr follows the status.
    let (status, detail) = message
        .split_once('\n')
        .expect("cc's output after a newline");
    assert_eq!(status, "cc failed: exit status: 1", "{message}");
    assert_eq!(
        detail, "fake cc: the link fails\nfake cc: second line",
        "{message}"
    );
}

/// GIVEN an output path that is the input file
/// WHEN `sisu build --format json` runs
/// THEN it exits 1, stderr is a `tool_error` record and the summary, and the input file is
/// unchanged
#[test]
fn build_with_json_format_should_refuse_an_output_that_would_overwrite_the_input() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    fs::write(dir.join("json_overwrite.sisu"), "fn main() {}\n").expect("writes");
    let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .current_dir(dir)
        .args([
            "build",
            "--format",
            "json",
            "json_overwrite.sisu",
            "-o",
            "json_overwrite.sisu",
        ])
        .output()
        .expect("sisu starts");
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        String::from_utf8_lossy(&out.stderr)
            .lines()
            .collect::<Vec<_>>(),
        [
            r#"{"version":1,"kind":"tool_error","message":"output json_overwrite.sisu would overwrite the input"}"#,
            CLEAN_SUMMARY
        ]
    );
    assert_eq!(
        fs::read_to_string(dir.join("json_overwrite.sisu")).expect("reads"),
        "fn main() {}\n"
    );
}

/// GIVEN a program with a `let mut` variable that is never reassigned
/// WHEN it is built to an executable
/// THEN it exits 0, stderr ends with the summary for W0002, and the executable prints 3
#[test]
fn build_should_exit_0_and_print_a_warning_summary_when_the_program_has_only_a_warning() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    fs::write(
        dir.join("warnings_only_build.sisu"),
        "fn main() {\n    let mut count = 3\n    print(count)\n}\n",
    )
    .expect("writes");
    let exe = dir.join("warnings_only_build");
    let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .current_dir(dir)
        .args(["build", "warnings_only_build.sisu", "-o"])
        .arg(&exe)
        .output()
        .expect("sisu starts");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert!(
        stderr.ends_with(
            "\n\nsisu: 1 warning\nsisu: for more on a code, run `sisu explain <code>`: W0002\n"
        ),
        "{stderr}"
    );
    let run = Command::new(&exe).output().expect("the program starts");
    assert_eq!(run.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&run.stdout), "3\n");
}

/// The program of issue 226: `Leaf` chooses `Outer<..Outer<Leaf>..>` with `levels` levels, and
/// `W<T>` chooses `T.B.B.B`, which closes a loop that is `levels` choices long. The choice of `W`
/// is on line 17, column 14.
fn long_choice_loop(levels: usize) -> String {
    let nested = format!("{}Leaf{}", "Outer<".repeat(levels), ">".repeat(levels));
    format!(
        "interface Base {{\n    type B: Holder\n}}\ninterface Holder: Base {{}}\nstruct Leaf {{}}\nextend Leaf: Base {{\n    type B = {nested}\n}}\nextend Leaf: Holder {{}}\nstruct Outer<T> {{}}\nextend<T: Holder> Outer<T>: Base {{\n    type B = W<T>\n}}\nextend<T: Holder> Outer<T>: Holder {{}}\nstruct W<T> {{}}\nextend<T: Holder> W<T>: Base {{\n    type B = T.B.B.B\n}}\nextend<T: Holder> W<T>: Holder {{}}\nfn get<S: Holder>(_s: S) {{\n    let _x: [S.B.B.B] = []\n}}\nfn main() {{\n    get(Leaf())\n}}\n"
    )
}

/// GIVEN the program of issue 226, whose choices close a loop after 17 choices
/// WHEN it is built
/// THEN it exits 1 with E0030 at 17:14, and the compiler does not panic
#[test]
fn build_should_report_e0030_for_a_loop_of_17_choices_and_not_panic() {
    let out = run_on("loop_of_17_choices", &long_choice_loop(17), &["build"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("error[E0030]"), "{stderr}");
    assert!(stderr.contains("loop_of_17_choices.sisu:17:14"), "{stderr}");
    assert!(!stderr.contains("panicked"), "{stderr}");
}

/// GIVEN the program of issue 226 with 200 levels, so that the loop closes at a type that the
/// checker does not follow
/// WHEN it is checked and then built
/// THEN the check exits 0, and the build exits 1 with E0030 at 17:14 and does not panic
#[test]
fn build_should_report_e0030_for_a_loop_that_only_the_instance_meets_and_not_panic() {
    let source = long_choice_loop(200);
    let checked = check("loop_of_200_choices_check", &source);
    assert_eq!(checked.status.code(), Some(0), "{checked:?}");
    let out = run_on("loop_of_200_choices", &source, &["build"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("error[E0030]"), "{stderr}");
    assert!(
        stderr.contains("loop_of_200_choices.sisu:17:14"),
        "{stderr}"
    );
    assert!(!stderr.contains("panicked"), "{stderr}");
}

/// GIVEN the program of issue 226 with 40 levels, whose type for the loop is 287 bytes long
/// WHEN `sisu check` runs on it
/// THEN it exits 1 with E0030 at 17:14, and the name of the associated type ends with `.B`
#[test]
fn check_should_end_the_name_of_a_long_associated_type_with_its_own_name() {
    let out = check("loop_of_40_choices", &long_choice_loop(40));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("loop_of_40_choices.sisu:17:14"), "{stderr}");
    let first = stderr.lines().next().expect("an error line");
    let name = first.split('`').nth(1).expect("a type name in backticks");
    assert!(name.starts_with("W<Outer<Outer<"), "{first}");
    assert_eq!(name.rsplit('.').next(), Some("B"), "{first}");
}

/// GIVEN a chain that ends but is 129 steps long: `W<T>` chooses the `B` of `T`, `Done` chooses
/// itself, and `main` calls a generic function with `W<..W<Done>..>` of 129 levels
/// WHEN it is built
/// THEN it exits 1 with E0030 at 12:14, and the message names the type that the walk began at,
/// which needs the steps, and the name is cut but still ends in the name `.B` of the type
#[test]
fn build_should_name_the_start_of_a_chain_that_needs_more_than_128_steps() {
    let nested = format!("{}Done{}", "W<".repeat(129), ">".repeat(129));
    let source = format!(
        "interface Base {{\n    type B: Holder\n}}\ninterface Holder: Base {{}}\nstruct Done {{}}\nextend Done: Base {{\n    type B = Done\n}}\nextend Done: Holder {{}}\nstruct W<T> {{}}\nextend<T: Holder> W<T>: Base {{\n    type B = T.B\n}}\nextend<T: Holder> W<T>: Holder {{}}\nfn get<S: Holder>(_s: S) {{\n    let _x: [S.B] = []\n}}\nfn main() {{\n    get({nested}())\n}}\n"
    );
    let out = run_on("chain_of_129_steps", &source, &["build"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("chain_of_129_steps.sisu:12:14"), "{stderr}");
    let first = stderr.lines().next().expect("an error line");
    assert!(first.starts_with("error[E0030]: "), "{first}");
    // The name is the first text in backticks. It is the type that the walk began at: not the one
    // it stopped at (`W<Done>.B`), and it ends with the name of the associated type.
    let name = first.split('`').nth(1).expect("a type name in backticks");
    assert!(name.starts_with("W<W<W<W<"), "{first}");
    assert_eq!(name.rsplit('.').next(), Some("B"), "{first}");
    assert_ne!(name, "W<Done>.B", "{first}");
}

/// GIVEN a file with an error
/// WHEN `sisu check` runs with and without `--format text`
/// THEN both runs exit 1, print the same stderr, and it starts with the text error E0001
#[test]
fn check_should_print_text_diagnostics_when_the_format_flag_is_absent() {
    let source = "fn main() {\n    let n = 0\n    n = 1\n}\n";
    let plain = run_on("format_text_is_the_default", source, &["check"]);
    let text = run_on(
        "format_text_is_the_default",
        source,
        &["check", "--format", "text"],
    );
    assert_eq!(text.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&text.stderr).starts_with("error[E0001]: "),
        "{}",
        String::from_utf8_lossy(&text.stderr)
    );
    assert_eq!(text.stderr, plain.stderr);
}

/// GIVEN enums declared before the enums they hold, an enum with no fields and an enum with 257
/// variants
/// WHEN they are built with `--emit ir`
/// THEN each enum type has the smallest tag that holds its variants, and storage for its largest
/// payload
/// AND the enum with no fields is its tag integer, with no type of its own
#[test]
fn emit_ir_should_size_each_enum_by_its_variant_count_and_largest_payload() {
    use std::fmt::Write as _;
    // `Outer` is declared before the `Pair?` it holds and `Holder` before the `Trio` it holds,
    // so each layout needs a later one's first. `Wide` has 257 variants, one more than an `i8`
    // tag holds.
    let wide = (0..257).fold(String::new(), |mut wide, v| {
        writeln!(wide, "    V{v}").expect("writing to a `String` should not fail");
        wide
    });
    // `main` builds each variant that the comparisons do not, so that none of them is unused.
    let builds = (1..256).fold(String::new(), |mut builds, v| {
        writeln!(builds, "    let _ = Wide.V{v}").expect("writing to a `String` should not fail");
        builds
    });
    let source = format!(
        "enum Outer {{\n    Maybe(Pair?)\n}}\n\n\
         enum Pair {{\n    Two(i64, i64)\n}}\n\n\
         enum Holder {{\n    Wrap(Trio)\n}}\n\n\
         enum Trio {{\n    Three(i64, i64, i64)\n}}\n\n\
         enum Light {{\n    Red\n    Green\n}}\n\n\
         enum Wide {{\n{wide}}}\n\n\
         fn main() {{\n    \
         print(Outer.Maybe(Pair.Two(1, 2)) == Outer.Maybe(None))\n    \
         print(Holder.Wrap(Trio.Three(1, 2, 3)) == Holder.Wrap(Trio.Three(1, 2, 4)))\n    \
         print(Light.Red == Light.Green)\n    \
         print(Wide.V256 == Wide.V0)\n\
         {builds}}}\n"
    );
    let out = run_on(
        "enum_layouts_follow_the_target",
        &source,
        &["build", "--emit", "ir"],
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let ir = String::from_utf8_lossy(&out.stdout);
    // The tag is the smallest that holds the variant count. The storage is sized and aligned for
    // the largest payload. A `Pair?` takes the 24 bytes of `%sisu.Pair`, because its `None` is a
    // spare tag. A `%sisu.Trio` takes 32 bytes. An enum with no field is its tag integer, and it
    // has no type.
    for wanted in [
        "%sisu.Pair = type { i8, [2 x i64] }",
        "%sisu.Outer = type { i8, [3 x i64] }",
        "%sisu.Trio = type { i8, [3 x i64] }",
        "%sisu.Holder = type { i8, [4 x i64] }",
    ] {
        assert!(ir.contains(wanted), "missing {wanted:?} in\n{ir}");
    }
    for unwanted in ["%sisu.Light = type", "%sisu.Wide = type"] {
        assert!(!ir.contains(unwanted), "found {unwanted:?} in\n{ir}");
    }
}

/// GIVEN a copy of `sisu` with no runtime library beside it, and a temporary directory that is
/// absent
/// WHEN it runs `build` and `run`, with the default allocator, with `--allocator system` and, on
/// Linux, with `--sanitize address`
/// THEN each run exits 1 and stderr says the runtime library is not found, with the archive of the
/// allocator, and says to run the Sisu install line again or to run `cargo build --workspace` in a
/// clone
///
/// A `sisu` with no runtime library beside it says so before it compiles: with no
/// temporary directory, a compile would fail at the object file first.
#[test]
fn build_and_run_should_report_a_missing_runtime_library_before_they_compile() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("missing_runtime");
    drop(fs::remove_dir_all(&dir));
    fs::create_dir_all(&dir).expect("creates");
    let sisu = dir.join("sisu");
    fs::hard_link(env!("CARGO_BIN_EXE_sisu"), &sisu).expect("links");
    fs::write(dir.join("one.sisu"), "fn main() {\n    print(1)\n}\n").expect("writes");
    for args in [
        &["build", "one.sisu", "-o", "one"][..],
        &["run", "one.sisu"],
        &["build", "--allocator", "system", "one.sisu", "-o", "one"],
        &["run", "--allocator", "system", "one.sisu"],
        #[cfg(target_os = "linux")]
        &["build", "--sanitize", "address", "one.sisu", "-o", "one"],
        #[cfg(target_os = "linux")]
        &["run", "--sanitize", "address", "one.sisu"],
    ] {
        let out = Command::new(&sisu)
            .current_dir(&dir)
            .env("TMPDIR", dir.join("absent"))
            .args(args)
            .output()
            .expect("sisu starts");
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.starts_with("sisu: runtime library not found at "),
            "{args:?}: {stderr}"
        );
        let archive = if args.contains(&"system") || args.contains(&"--sanitize") {
            "/libsisu_runtime_system.a;"
        } else {
            "/libsisu_runtime_mimalloc.a;"
        };
        assert!(stderr.contains(archive), "{args:?}: {stderr}");
        assert!(
            stderr.contains(
                "run the Sisu install line again, or run `cargo build --workspace` in a clone"
            ),
            "{args:?}: {stderr}"
        );
    }
}

/// GIVEN output paths in a missing directory, in a regular file, under a regular file, and a
/// directory
/// WHEN `sisu build -o` runs with each path
/// THEN each run exits 1 and stderr is the message for that path, so the compile does not start
///
/// An output whose directory does not exist, or that is a directory, is reported before
/// the compile.
#[test]
fn build_should_report_a_bad_output_path_before_it_compiles() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("bad_output_path");
    drop(fs::remove_dir_all(&dir));
    fs::create_dir_all(dir.join("outdir")).expect("creates");
    fs::write(dir.join("regular"), "").expect("writes");
    fs::write(dir.join("one.sisu"), "fn main() {\n    print(1)\n}\n").expect("writes");
    for (output, expected) in [
        (
            "missing/one",
            "sisu: output directory missing does not exist\n",
        ),
        ("outdir", "sisu: output outdir is a directory\n"),
        (
            "regular/one",
            "sisu: output directory regular is not a directory\n",
        ),
        (
            "regular/sub/one",
            "sisu: cannot access output directory regular/sub: Not a directory (os error 20)\n",
        ),
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
            .current_dir(&dir)
            .env("TMPDIR", dir.join("absent"))
            .args(["build", "one.sisu", "-o", output])
            .output()
            .expect("sisu starts");
        assert_eq!(out.status.code(), Some(1), "{output}");
        assert_eq!(String::from_utf8_lossy(&out.stderr), expected);
    }
}

#[cfg(unix)]
struct ModeGuard {
    path: PathBuf,
    restore_mode: u32,
}

#[cfg(unix)]
impl ModeGuard {
    fn set(path: PathBuf, mode: u32, restore_mode: u32) -> Self {
        use std::os::unix::fs::PermissionsExt;

        fs::set_permissions(&path, fs::Permissions::from_mode(mode))
            .expect("should set directory permissions");
        Self { path, restore_mode }
    }

    fn restore(path: PathBuf, restore_mode: u32) -> Self {
        Self { path, restore_mode }
    }
}

#[cfg(unix)]
impl Drop for ModeGuard {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;

        drop(fs::set_permissions(
            &self.path,
            fs::Permissions::from_mode(self.restore_mode),
        ));
    }
}

/// Takes write permission from `dir`. Returns `false` when the user can still create a file in it,
/// as root can: the test then cannot show an unwritable directory.
fn make_unwritable(dir: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;

    fs::set_permissions(dir, fs::Permissions::from_mode(0o555)).expect("locks the directory");
    let probe = dir.join("probe");
    if fs::write(&probe, "").is_ok() {
        fs::remove_file(&probe).expect("removes the probe");
        return false;
    }
    true
}

/// GIVEN a directory with mode 0o555
/// WHEN `sisu build --timings` writes its output into it
/// THEN it exits 1 and stderr names the output directory
/// AND no stage of the front end ran
///
/// An output directory that cannot be written is reported before the compile, not by the linker
/// after it. The test looks for `timings: lex`, a line that comes before the codegen.
#[test]
fn build_should_report_an_output_directory_it_cannot_write_before_it_compiles() {
    let dir = scratch_path::empty_dir("unwritable_output_dir");
    let locked = dir.join("ro");
    fs::create_dir(&locked).expect("creates");
    fs::write(dir.join("one.sisu"), "fn main() {\n    print(1)\n}\n").expect("writes");
    let _guard = ModeGuard::restore(locked.clone(), 0o700);
    if !make_unwritable(&locked) {
        eprintln!("skipped: the user can write in a directory with mode 0o555");
        return;
    }
    let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .current_dir(&dir)
        .args(["build", "--timings", "one.sisu", "-o", "ro/one"])
        .output()
        .expect("sisu starts");
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.lines().any(|line| line.starts_with("timings: lex")),
        "the front end ran: {stderr}"
    );
    assert_eq!(
        stderr.lines().next(),
        Some("sisu: cannot write to output directory ro: Permission denied (os error 13)")
    );
}

/// GIVEN `TMPDIR` set to a path that does not exist, and a good output path
/// WHEN `sisu build --timings` runs
/// THEN it exits 1, stdout is empty and stderr names the temporary directory
/// AND no stage of the front end ran
///
/// A temporary directory that is missing is reported before the compile, not by the write of the
/// first object after it.
#[test]
fn build_should_report_a_missing_temporary_directory_before_it_compiles() {
    let dir = scratch_path::empty_dir("temp_dir_missing_before_compile");
    fs::write(dir.join("one.sisu"), "fn main() {\n    print(1)\n}\n").expect("writes");
    let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .current_dir(&dir)
        .env("TMPDIR", "absent")
        .args(["build", "--timings", "one.sisu", "-o", "one"])
        .output()
        .expect("sisu starts");
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.lines().any(|line| line.starts_with("timings: lex")),
        "the front end ran: {stderr}"
    );
    assert_eq!(
        stderr.lines().next(),
        Some("sisu: temporary directory absent does not exist")
    );
}

/// GIVEN `TMPDIR` set to a directory with mode 0o555, and a good output path
/// WHEN `sisu build --timings` runs
/// THEN it exits 1, stdout is empty and stderr names the temporary directory
/// AND no stage of the front end ran
///
/// A temporary directory that cannot be written is reported before the compile, not by the write
/// of the first object after it.
#[test]
fn build_should_report_a_temporary_directory_it_cannot_write_before_it_compiles() {
    let dir = scratch_path::empty_dir("unwritable_temp_dir");
    let locked = dir.join("ro");
    fs::create_dir(&locked).expect("creates");
    fs::write(dir.join("one.sisu"), "fn main() {\n    print(1)\n}\n").expect("writes");
    let _guard = ModeGuard::restore(locked.clone(), 0o700);
    if !make_unwritable(&locked) {
        eprintln!("skipped: the user can write in a directory with mode 0o555");
        return;
    }
    let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .current_dir(&dir)
        .env("TMPDIR", "ro")
        .args(["build", "--timings", "one.sisu", "-o", "one"])
        .output()
        .expect("sisu starts");
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.lines().any(|line| line.starts_with("timings: lex")),
        "the front end ran: {stderr}"
    );
    assert_eq!(
        stderr.lines().next(),
        Some("sisu: cannot write to temporary directory ro: Permission denied (os error 13)")
    );
}

/// GIVEN a directory with mode 0o555 that holds a file `out` that can be written
/// WHEN `sisu build` writes to `<dir>/out` with the default linker
/// THEN it exits 0 and `out` runs
///
/// This test guards the check of the output directory. A linker opens an existing output for
/// writing and does not touch its directory. A check of the directory would refuse a build that
/// works. The test passes before the check exists. On macOS, `ld64` keeps the mode of the file
/// it writes into, so there the file starts executable.
#[test]
fn build_should_overwrite_a_writable_output_file_in_a_directory_it_cannot_write() {
    use std::os::unix::fs::PermissionsExt;

    let dir = scratch_path::empty_dir("writable_output_in_locked_dir");
    let locked = dir.join("ro");
    fs::create_dir(&locked).expect("creates");
    fs::write(locked.join("out"), "").expect("writes");
    let mode = if cfg!(target_os = "macos") {
        0o755
    } else {
        0o644
    };
    fs::set_permissions(locked.join("out"), fs::Permissions::from_mode(mode)).expect("sets mode");
    fs::write(dir.join("one.sisu"), "fn main() {\n    print(1)\n}\n").expect("writes");
    if !make_unwritable(&locked) {
        eprintln!("skipped: the user can write in a directory with mode 0o555");
        return;
    }
    let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .current_dir(&dir)
        .args(["build", "one.sisu", "-o", "ro/out"])
        .output()
        .expect("sisu starts");
    // Unlock first, so that the next run can remove the directory even if an assertion fails.
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).expect("unlocks");
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let run = Command::new(locked.join("out"))
        .output()
        .expect("out starts");
    assert_eq!(String::from_utf8_lossy(&run.stdout), "1\n");
}

/// Runs `sisu build one.sisu -o <output>` in `dir`, with the default linker.
fn build_one(dir: &Path, output: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_sisu"))
        .current_dir(dir)
        .args(["build", "one.sisu", "-o", output])
        .output()
        .expect("sisu starts")
}

/// GIVEN a file `out` that holds text and has mode 0o444, in a directory that can be written
/// WHEN `sisu build` writes to `out` with the default linker
/// THEN it exits 0 and `out` runs
///
/// The linker replaces an output that cannot be written through its writable directory. So the
/// early check refuses only when neither the file nor the directory can be written. The test
/// fails when the check looks at the file alone. Not on macOS: `ld64` refuses such a file.
#[cfg(not(target_os = "macos"))]
#[test]
fn build_should_replace_a_read_only_output_file_in_a_directory_it_can_write() {
    use std::os::unix::fs::PermissionsExt;

    let dir = scratch_path::empty_dir("read_only_output_in_writable_dir");
    fs::write(dir.join("one.sisu"), "fn main() {\n    print(1)\n}\n").expect("writes");
    fs::write(dir.join("out"), "old\n").expect("writes");
    fs::set_permissions(dir.join("out"), fs::Permissions::from_mode(0o444)).expect("locks");
    let out = build_one(&dir, "out");
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let run = Command::new(dir.join("out")).output().expect("out starts");
    assert_eq!(String::from_utf8_lossy(&run.stdout), "1\n");
}

/// GIVEN a file `out` that holds text and has mode 0o444, in a directory that can be written
/// WHEN `sisu build --timings` writes to `out` on macOS
/// THEN it exits 1 and stderr names the output file
/// AND no stage of the front end ran
///
/// Apple's `ld64` refuses an existing output that it cannot write, and does not replace it
/// through its directory. The test needs a user that is not root.
#[cfg(target_os = "macos")]
#[test]
fn build_should_report_a_read_only_output_file_before_it_compiles_on_macos() {
    use std::os::unix::fs::PermissionsExt;

    let dir = scratch_path::empty_dir("read_only_output_macos");
    fs::write(dir.join("one.sisu"), "fn main() {\n    print(1)\n}\n").expect("writes");
    fs::write(dir.join("out"), "old\n").expect("writes");
    fs::set_permissions(dir.join("out"), fs::Permissions::from_mode(0o444)).expect("locks");
    if fs::OpenOptions::new()
        .write(true)
        .open(dir.join("out"))
        .is_ok()
    {
        eprintln!("skipped: the user can write a file with mode 0o444");
        return;
    }
    let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .current_dir(&dir)
        .args(["build", "--timings", "one.sisu", "-o", "out"])
        .output()
        .expect("sisu starts");
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.lines().any(|line| line.starts_with("timings: lex")),
        "the front end ran: {stderr}"
    );
    assert_eq!(
        stderr.lines().next(),
        Some("sisu: cannot write to output file out: Permission denied (os error 13)")
    );
}

/// GIVEN a directory with mode 0o555 that holds a file `out` with mode 0o644
/// WHEN `sisu build --timings` writes to `ro/out` on macOS
/// THEN it exits 1 and stderr says that `ro/out` is not executable
/// AND no stage of the front end ran
///
/// Apple's `ld64` cannot remove `out` from the locked directory, so it writes into the file and
/// keeps mode 0o644. Without the check, the build exits 0 and gives a file that cannot run.
#[cfg(target_os = "macos")]
#[test]
fn build_should_report_an_output_file_it_cannot_make_executable_before_it_compiles_on_macos() {
    use std::os::unix::fs::PermissionsExt;

    let dir = scratch_path::empty_dir("non_executable_output_macos");
    let locked = dir.join("ro");
    fs::create_dir(&locked).expect("creates");
    fs::write(locked.join("out"), "").expect("writes");
    fs::write(dir.join("one.sisu"), "fn main() {\n    print(1)\n}\n").expect("writes");
    if !make_unwritable(&locked) {
        eprintln!("skipped: the user can write in a directory with mode 0o555");
        return;
    }
    let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .current_dir(&dir)
        .args(["build", "--timings", "one.sisu", "-o", "ro/out"])
        .output()
        .expect("sisu starts");
    // Unlock first, so that the next run can remove the directory even if an assertion fails.
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).expect("unlocks");
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.lines().any(|line| line.starts_with("timings: lex")),
        "the front end ran: {stderr}"
    );
    assert_eq!(
        stderr.lines().next(),
        Some(
            "sisu: output file ro/out is not executable, and ld cannot replace it: cannot write \
             to output directory ro: Permission denied (os error 13)"
        )
    );
}

/// GIVEN the output `/dev/null`, in the directory `/dev` that a normal user cannot write
/// WHEN `sisu build` writes to it
/// THEN it exits 0
///
/// An existing output such as `/dev/null` can pass its own write check even when its directory
/// cannot be written. The test fails when the check looks at the directory alone.
#[test]
fn build_should_accept_an_output_that_is_not_a_regular_file() {
    let dir = scratch_path::empty_dir("output_not_a_regular_file");
    fs::write(dir.join("one.sisu"), "fn main() {\n    print(1)\n}\n").expect("writes");
    let out = build_one(&dir, "/dev/null");
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// GIVEN a file `out` with mode 0o444, in a directory with mode 0o555
/// WHEN `sisu build --timings` writes to `ro/out`
/// THEN it exits 1 and stderr names the output file
/// AND no stage of the front end ran
///
/// Neither the file nor its directory can be written, so the build cannot work. The test needs a
/// user that is not root. It passes before the rule for a file that cannot be written changes,
/// and it guards that rule.
#[test]
fn build_should_report_a_read_only_output_file_in_a_read_only_directory_before_it_compiles() {
    use std::os::unix::fs::PermissionsExt;

    let dir = scratch_path::empty_dir("read_only_output_in_read_only_dir");
    let locked = dir.join("ro");
    fs::create_dir(&locked).expect("creates");
    fs::write(dir.join("one.sisu"), "fn main() {\n    print(1)\n}\n").expect("writes");
    fs::write(locked.join("out"), "old\n").expect("writes");
    fs::set_permissions(locked.join("out"), fs::Permissions::from_mode(0o444)).expect("locks");
    if !make_unwritable(&locked) {
        eprintln!("skipped: the user can write in a directory with mode 0o555");
        return;
    }
    let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .current_dir(&dir)
        .args(["build", "--timings", "one.sisu", "-o", "ro/out"])
        .output()
        .expect("sisu starts");
    // Unlock first, so that the next run can remove the directory even if an assertion fails.
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).expect("unlocks");
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.lines().any(|line| line.starts_with("timings: lex")),
        "the front end ran: {stderr}"
    );
    assert_eq!(
        stderr.lines().next(),
        Some("sisu: cannot write to output file ro/out: Permission denied (os error 13)")
    );
}

/// GIVEN a link `ro/out` to a file that does not exist yet, in a writable directory
/// AND `ro` has mode 0o555
/// WHEN `sisu build` writes to `ro/out` with the default linker
/// THEN it exits 0 and the target runs
///
/// The linker opens the target of a link. It does not touch the directory of the link. So an
/// output that is a link gets no early check. The test needs a user that is not root.
#[test]
fn build_should_follow_an_output_link_into_a_directory_it_can_write() {
    use std::os::unix::fs::PermissionsExt;

    let dir = scratch_path::empty_dir("output_link_in_read_only_dir");
    let locked = dir.join("ro");
    fs::create_dir(&locked).expect("creates");
    fs::create_dir(dir.join("real")).expect("creates");
    fs::write(dir.join("one.sisu"), "fn main() {\n    print(1)\n}\n").expect("writes");
    std::os::unix::fs::symlink("../real/target", locked.join("out")).expect("links");
    if !make_unwritable(&locked) {
        eprintln!("skipped: the user can write in a directory with mode 0o555");
        return;
    }
    let out = build_one(&dir, "ro/out");
    // Unlock first, so that the next run can remove the directory even if an assertion fails.
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).expect("unlocks");
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let run = Command::new(dir.join("real/target"))
        .output()
        .expect("the target starts");
    assert_eq!(String::from_utf8_lossy(&run.stdout), "1\n");
}

/// GIVEN `TMPDIR` set to the empty string, and a current directory that can be written
/// WHEN `sisu build` and `sisu run` run
/// THEN each exits 0 and the program prints 1
///
/// An empty `TMPDIR` means the current directory, so `sisu` accepts it and reports no error.
#[test]
fn build_and_run_should_accept_an_empty_temporary_directory() {
    let dir = scratch_path::empty_dir("empty_temp_dir");
    fs::write(dir.join("one.sisu"), "fn main() {\n    print(1)\n}\n").expect("writes");
    let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .current_dir(&dir)
        .env("TMPDIR", "")
        .args(["build", "one.sisu", "-o", "one"])
        .output()
        .expect("sisu starts");
    assert_eq!(
        out.status.code(),
        Some(0),
        "build: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .current_dir(&dir)
        .env("TMPDIR", "")
        .args(["run", "--no-cache", "one.sisu"])
        .output()
        .expect("sisu starts");
    assert_eq!(
        out.status.code(),
        Some(0),
        "run: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), "1\n");
}

/// GIVEN `--rc-checks`, `-O2`, `-O3` and `--linker`, placed before or after the file
/// WHEN `sisu build` runs
/// THEN each build exits 0 and its executable prints 1
/// AND `--emit ir -O2` after the file gives the `default<O2>` sections
///
/// `build`'s flags go before or after the file, in any order. The `--linker` rows run on Linux
/// only: Apple's clang has no `bfd`, and for `lld` it looks for `ld64.lld`, which `.llvm/23` lacks.
#[test]
fn build_should_accept_its_flags_in_any_order_before_or_after_the_file() {
    let dir = scratch_path::empty_dir("flags_in_any_order");
    fs::write(dir.join("f.sisu"), "fn main() {\n    print(1)\n}\n").expect("writes");
    // `ld.lld` is in LLVM's `bin`.
    let path = std::env::var_os("PATH").unwrap_or_default();
    let path = std::env::join_paths(
        std::iter::once(Path::new(env!("LLVM_SYS_231_PREFIX")).join("bin"))
            .chain(std::env::split_paths(&path)),
    )
    .expect("PATH joins");
    let sisu = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
            .current_dir(&dir)
            .env("PATH", &path)
            .args(args)
            .output()
            .expect("sisu starts");
        assert_eq!(
            out.status.code(),
            Some(0),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        out
    };
    for args in [
        &[
            "build",
            "--rc-checks",
            "-O2",
            "--linker",
            "bfd",
            "f.sisu",
            "-o",
            "e",
        ][..],
        &["build", "f.sisu", "-o", "e", "-O2", "--rc-checks"],
        &["build", "--rc-checks", "-O3", "f.sisu", "-o", "e"],
        &[
            "build",
            "--linker",
            "lld",
            "--rc-checks",
            "f.sisu",
            "-o",
            "e",
        ],
        &["build", "f.sisu", "-o", "e", "--linker", "lld"],
    ]
    .into_iter()
    .filter(|args| cfg!(target_os = "linux") || !args.contains(&"--linker"))
    {
        // It is absent before the first build, so a failure here is expected and harmless.
        drop(fs::remove_file(dir.join("e")));
        sisu(args);
        let run = Command::new(dir.join("e"))
            .output()
            .expect("the program starts");
        assert_eq!(String::from_utf8_lossy(&run.stdout), "1\n", "{args:?}");
    }
    let out = sisu(&["build", "--emit", "ir", "-O2", "f.sisu"]);
    assert!(
        String::from_utf8_lossy(&out.stdout).starts_with("; before default<O2>\n"),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
}

/// GIVEN a source file in the current directory, and one in the parent directory
/// WHEN `sisu build` runs without `-o`, and with `-o`
/// THEN the executable is named after the file without its extension, in the current directory, and
/// it
/// prints the expected output
///
/// Without `-o`, `build` names the executable after the file, without its extension, in the
/// current directory, wherever the file is.
#[test]
fn build_should_name_the_executable_after_the_file_stem_in_the_current_directory() {
    let dir = scratch_path::empty_dir("build_writes_the_stem");
    let source = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/run"));
    fs::copy(source.join("loops.sisu"), dir.join("loops.sisu")).expect("copies");
    fs::create_dir(dir.join("sub")).expect("creates");
    let expected = fs::read_to_string(source.join("loops.out")).expect("reads");
    for (cwd, args, exe) in [
        (&dir, &["build", "loops.sisu"][..], dir.join("loops")),
        (
            &dir,
            &["build", "loops.sisu", "-o", "sub/x"],
            dir.join("sub/x"),
        ),
        (
            &dir.join("sub"),
            &["build", "../loops.sisu"],
            dir.join("sub/loops"),
        ),
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
            .current_dir(cwd)
            .args(args)
            .output()
            .expect("sisu starts");
        assert_eq!(
            out.status.code(),
            Some(0),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let run = Command::new(&exe).output().expect("the program starts");
        assert_eq!(String::from_utf8_lossy(&run.stdout), expected, "{args:?}");
    }
}

/// GIVEN a file with an error
/// WHEN `sisu check --format json` runs
/// THEN it exits 1 and stderr is two JSON lines: the E0001 diagnostic and the summary
///
/// `--format` follows the subcommand.
#[test]
fn check_should_print_json_records_when_format_follows_the_subcommand() {
    let out = run_on(
        "format_after_the_subcommand",
        "fn main() {\n    let n = 0\n    n = 1\n}\n",
        &["check", "--format", "json"],
    );
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    let lines: Vec<serde_json::Value> = stderr
        .lines()
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("{e}: {l}")))
        .collect();
    assert_eq!(lines.len(), 2, "{stderr}");
    assert_eq!(lines[0]["code"], "E0001", "{stderr}");
    assert_eq!(lines[1]["kind"], "summary", "{stderr}");
}

/// GIVEN `--emit ast` with `-o x`
/// WHEN `sisu build` runs
/// THEN it exits 2 with a usage error
///
/// `--emit` prints to stdout, so it takes no `-o`.
#[test]
fn emit_should_exit_2_when_the_command_also_has_an_output_flag() {
    assert_usage_errors(&[&["build", "--emit", "ast", "f.sisu", "-o", "x"]]);
}

/// Runs `sisu <args>` in the target tmp dir.
fn sisu_in_tmp(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_sisu"))
        .current_dir(env!("CARGO_TARGET_TMPDIR"))
        .args(args)
        .output()
        .expect("sisu starts")
}

/// GIVEN programs given with `-e`, one valid and one with a warning
/// WHEN `sisu check -e` runs
/// THEN the valid program exits 0 with empty stderr, and the warning names `<inline>` at its
/// position
///
/// `check -e` reports a program given on the command line, named `<inline>`.
#[test]
fn check_should_report_an_inline_program_under_the_name_inline() {
    let out = sisu_in_tmp(&["check", "-e", "fn main() { print(1) }"]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&out.stderr), "");

    let out = sisu_in_tmp(&["check", "-e", "fn main() { let mut x = 1; print(x) }"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert!(
        stderr.starts_with(
            "warning[W0002]: `x` is never reassigned\n --> <inline>:1:21\n  |\n\
             1 | fn main() { let mut x = 1; print(x) }\n"
        ),
        "{stderr}"
    );
}

/// GIVEN an inline program with an error
/// WHEN `sisu check --format json -e` runs
/// THEN it exits 1 and the file of the first record is `<inline>`
#[test]
fn check_should_name_the_file_inline_in_json_diagnostics_for_an_inline_program() {
    let out = sisu_in_tmp(&["check", "--format", "json", "-e", "fn main() { x }"]);
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    let first = stderr.lines().next().expect("a diagnostic");
    let record: serde_json::Value = serde_json::from_str(first).expect("JSON");
    assert_eq!(record["primary"]["file"], "<inline>", "{stderr}");
}

/// GIVEN an inline program that prints 7
/// WHEN `sisu build -e` runs with `-o`, and with `--emit tir`
/// THEN the executable prints 7, and the TIR is the same as the TIR of a file with that program
#[test]
fn build_should_compile_an_inline_program_like_the_same_file() {
    let dir = scratch_path::empty_dir("build_takes_an_inline_program");
    let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .current_dir(&dir)
        .args(["build", "-e", "fn main() { print(7) }", "-o", "e"])
        .output()
        .expect("sisu starts");
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let run = Command::new(dir.join("e"))
        .output()
        .expect("the program starts");
    assert_eq!(String::from_utf8_lossy(&run.stdout), "7\n");

    let file = dir.join("p.sisu");
    fs::write(&file, "fn main() { print(7) }").expect("the program should be written");
    let from_file = sisu_in_tmp(&["build", "--emit", "tir", file.to_str().expect("UTF-8 path")]);
    let inline = sisu_in_tmp(&["build", "--emit", "tir", "-e", "fn main() { print(7) }"]);
    assert_eq!(inline.status.code(), Some(0));
    assert_ne!(inline.stdout, Vec::<u8>::new());
    assert_eq!(inline.stdout, from_file.stdout);
}

/// GIVEN an inline program and no `-o`
/// WHEN `sisu build -e` runs
/// THEN it exits 2 and the error says an inline program needs `-o <output>`
///
/// An inline program has no name to give an executable.
#[test]
fn build_should_exit_2_when_an_inline_program_has_no_output_path() {
    let stderr = assert_usage_errors(&[&["build", "-e", "fn main() {}"]]);
    assert!(
        stderr.starts_with("error: an inline program needs `-o <output>` to build an executable\n"),
        "{stderr}"
    );
}

/// GIVEN `-e` together with a file, `-e` twice, or `-e` with no value
/// WHEN `sisu` runs
/// THEN it exits 2 with a usage error
///
/// A file and `-e` exclude each other, and `-e` takes one program.
#[test]
fn inline_flag_should_exit_2_when_given_with_a_file_twice_or_without_a_value() {
    assert_usage_errors(&[
        &["check", "f.sisu", "-e", "fn main() {}"],
        &["build", "f.sisu", "-e", "fn main() {}", "-o", "x"],
        &["check", "-e", "a", "-e", "b"],
        &["check", "-e"],
    ]);
}

/// GIVEN an inline program that reads an array out of bounds
/// WHEN it is built with `-e` and run
/// THEN it exits 101 and stderr starts with `sisu: panic at <inline>:1:`
#[test]
fn built_inline_program_should_name_inline_in_its_panic_message() {
    let dir = scratch_path::empty_dir("inline_panic_names_inline");
    let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .current_dir(&dir)
        .args([
            "build",
            "-e",
            "fn main() { let a = [1]; print(a[3]) }",
            "-o",
            "e",
        ])
        .output()
        .expect("sisu starts");
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let run = Command::new(dir.join("e"))
        .output()
        .expect("the program starts");
    assert_eq!(run.status.code(), Some(101));
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(stderr.starts_with("sisu: panic at <inline>:1:"), "{stderr}");
}

/// GIVEN an inline program with an invalid byte
/// WHEN `sisu check -e` runs
/// THEN it exits 1 and reports E0072 at `<inline>:1:13`
#[test]
fn check_should_report_e0072_for_an_inline_program_that_is_not_utf8() {
    use std::os::unix::ffi::OsStrExt;

    let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .args(["check", "-e"])
        .arg(std::ffi::OsStr::from_bytes(b"fn main() { \xff }"))
        .output()
        .expect("sisu starts");
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.starts_with("error[E0072]: source is not valid UTF-8\n --> <inline>:1:13\n"),
        "{stderr}"
    );
}

/// `sisu run`, run from `tests/` with `TMPDIR` set to `tmp`, where it makes its directory.
fn sisu_run(tmp: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_sisu"));
    command
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/tests"))
        .env("TMPDIR", tmp)
        .arg("run")
        .arg("--no-cache");
    command
}

/// `sisu run`, run from `tests/` with `SISU_CACHE_DIR` set to `cache` and `TMPDIR` set to `tmp`.
fn sisu_run_cached(cache: &Path, tmp: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_sisu"));
    command
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/tests"))
        .env("SISU_CACHE_DIR", cache)
        .env("TMPDIR", tmp)
        .arg("run");
    command
}

/// Asserts that `sisu run` left nothing in `tmp`.
fn assert_empty(tmp: &Path) {
    let left: Vec<_> = fs::read_dir(tmp)
        .expect("reads the temp directory")
        .map(|entry| entry.expect("reads an entry").file_name())
        .collect();
    assert!(left.is_empty(), "left in {}: {left:?}", tmp.display());
}

/// GIVEN a program with a type error
/// AND `PATH` holds only `cc`
/// WHEN it is run with `--linker mold`
/// THEN it exits 1 and the first stderr line names the linker
/// AND the front end did not run: stderr holds no diagnostic
///
/// `sisu run` takes no `--timings`, so the type error shows whether the front end ran.
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "the linker probe runs on Linux only"
)]
fn run_should_find_a_missing_linker_before_the_front_end() {
    let tmp = scratch_path::empty_dir("run_missing_linker_tmp");
    let out = sisu_run(&tmp)
        .args(["--linker", "mold", "-e", "fn main() { let x: i64 = \"a\" }"])
        .env("PATH", scratch_path::only_cc("run_missing_linker_path"))
        .env_remove("COMPILER_PATH")
        .output()
        .expect("sisu starts");
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        stderr.lines().next(),
        Some("sisu: linker ld.mold not found on PATH; cc failed: exit status: 1")
    );
    assert!(!stderr.contains("E0032"), "the front end ran: {stderr}");
    assert!(
        !stderr
            .lines()
            .any(|line| line.starts_with("collect2 version") || line.starts_with("[cannot find")),
        "the message holds collect2's verbose lines: {stderr}"
    );
    assert_empty(&tmp);
}

/// GIVEN a program with a type error
/// AND `TMPDIR` set to a path that does not exist, and to a directory with mode 0o555
/// WHEN it is run
/// THEN it exits 1, stdout is empty and the first stderr line names the temporary directory
/// AND the front end did not run: stderr holds no diagnostic
///
/// `sisu run` takes no `--timings`, so the type error shows whether the front end ran. The row
/// for the directory with mode 0o555 needs a user that is not root.
#[test]
fn run_should_find_a_bad_temporary_directory_before_the_front_end() {
    let dir = scratch_path::empty_dir("run_bad_temp_dir_before_front_end");
    let absent = dir.join("absent");
    let locked = dir.join("ro");
    fs::create_dir(&locked).expect("creates");
    let mut rows = vec![(
        absent.clone(),
        format!(
            "sisu: temporary directory {} does not exist",
            absent.display()
        ),
    )];
    let _guard = ModeGuard::restore(locked.clone(), 0o700);
    if make_unwritable(&locked) {
        rows.push((
            locked.clone(),
            format!(
                "sisu: cannot write to temporary directory {}: Permission denied (os error 13)",
                locked.display()
            ),
        ));
    } else {
        eprintln!("skipped: the user can write in a directory with mode 0o555");
    }
    for (tmp, expected) in rows {
        let out = sisu_run(&tmp)
            .args(["-e", "fn main() { let x: i64 = \"a\" }"])
            .output()
            .expect("sisu starts");
        assert_eq!(out.status.code(), Some(1), "{tmp:?}");
        assert_eq!(String::from_utf8_lossy(&out.stdout), "", "{tmp:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(stderr.lines().next(), Some(expected.as_str()), "{tmp:?}");
        assert!(!stderr.contains("E0032"), "the front end ran: {stderr}");
    }
}

/// GIVEN a program with a warning, and a stderr that is `/dev/full`
/// WHEN `sisu` checks it, builds it, or runs it
/// THEN it exits 1 and not with an abort, the program does not run, and `run` leaves no directory
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "writes to /dev/full, which only Linux has"
)]
fn sisu_should_exit_1_and_leave_no_directory_when_stderr_is_full() {
    const WARNS: &str = "fn main() { let mut n = 1; print(n) }";
    let tmp = scratch_path::empty_dir("stderr_is_full");
    let full = || {
        fs::File::options()
            .write(true)
            .open("/dev/full")
            .expect("/dev/full exists on Linux")
    };
    let exe = tmp.join("program");
    let mut check = Command::new(env!("CARGO_BIN_EXE_sisu"));
    check.args(["check", "-e", WARNS]);
    let mut build = Command::new(env!("CARGO_BIN_EXE_sisu"));
    build.args(["build", "-e", WARNS, "-o"]).arg(&exe);
    let mut run = sisu_run(&tmp);
    run.args(["-e", WARNS]);
    for mut command in [check, build, run] {
        let out = command.stderr(full()).output().expect("sisu starts");
        assert_eq!(out.status.code(), Some(1), "{command:?}: {:?}", out.status);
        assert_eq!(String::from_utf8_lossy(&out.stdout), "", "{command:?}");
    }
    // `-o` names the build's output, which is whole; the run's own directory is gone.
    fs::remove_file(&exe).expect("build wrote the executable");
    assert_empty(&tmp);
}

/// GIVEN a program that echoes its arguments and its input
/// WHEN `sisu run` runs it with arguments, with input on stdin, and with `--`
/// THEN the output is the expected output, stderr is empty, a first `--` is dropped, a later `--`
/// passes
/// on, and the temporary directory is empty
#[test]
fn run_should_pass_stdin_and_arguments_to_the_program_and_leave_no_directory() {
    let tmp = scratch_path::empty_dir("run_passes_stdin_and_arguments");
    let case = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/run"));
    let mut child = sisu_run(&tmp)
        .args(["run/args_and_stdin.sisu", "a", "-x", "--flag"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("sisu starts");
    child
        .stdin
        .take()
        .expect("stdin is piped")
        .write_all(&fs::read(case.join("args_and_stdin.in")).expect("reads"))
        .expect("writes stdin");
    let out = child.wait_with_output().expect("sisu runs");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert_eq!(stderr, "");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        fs::read_to_string(case.join("args_and_stdin.out")).expect("reads")
    );
    // A first `--` is dropped, a later one passed on.
    for (args, expected) in [(&["--", "a"][..], "a\n"), (&["a", "--", "b"], "a\n--\nb\n")] {
        let out = sisu_run(&tmp)
            .arg("run/args_and_stdin.sisu")
            .args(args)
            .output()
            .expect("sisu starts");
        assert_eq!(out.status.code(), Some(0), "{args:?}");
        assert_eq!(String::from_utf8_lossy(&out.stdout), expected, "{args:?}");
    }
    assert_empty(&tmp);
}

/// GIVEN a program that ends well, one that overflows the stack, and one that panics
/// WHEN `sisu run` runs each
/// THEN the exit codes are 0, 139 and 101, a panic prints its output and message, and the temporary
/// directory is empty
#[test]
fn run_should_return_the_exit_status_of_the_program_and_leave_no_directory() {
    let tmp = scratch_path::empty_dir("run_passes_the_exit_code");
    let out = sisu_run(&tmp)
        .arg("run/args_none.sisu")
        .output()
        .expect("sisu starts");
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "0\n");
    // Without end, the recursion overflows the stack: SIGSEGV, 11, as a shell reports it.
    let out = sisu_run(&tmp)
        .args([
            "-e",
            "fn f(n: i64) -> i64 { f(n + 1) + 1 }\nfn main() { print(f(0)) }",
        ])
        .output()
        .expect("sisu starts");
    assert_eq!(
        out.status.code(),
        Some(128 + 11),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let run_fail = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/run-fail"));
    let out = sisu_run(&tmp)
        .current_dir(run_fail)
        .arg("panic.sisu")
        .output()
        .expect("sisu starts");
    assert_eq!(out.status.code(), Some(101));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "1\n");
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        fs::read_to_string(run_fail.join("panic.err")).expect("reads")
    );
    assert_empty(&tmp);
}

/// GIVEN the program `E0001.sisu`, which has a compile error
/// WHEN `sisu run` runs it
/// THEN it exits 1, stdout is empty, stderr is the blessed diagnostic, and the temporary directory
/// is
/// empty
#[test]
fn run_should_run_nothing_and_exit_1_when_the_program_has_a_compile_error() {
    let tmp = scratch_path::empty_dir("run_with_a_compile_error_runs_nothing");
    let diagnostics = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/diagnostics"));
    let out = sisu_run(&tmp)
        .current_dir(diagnostics)
        .arg("E0001.sisu")
        .output()
        .expect("sisu starts");
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        fs::read_to_string(diagnostics.join("E0001.err")).expect("reads")
    );
    assert_empty(&tmp);
}

/// GIVEN a valid program
/// WHEN `sisu run -O2 --rc-checks` runs it
/// THEN it exits 0, prints 0, and leaves the temporary directory empty
#[test]
fn run_should_accept_build_flags_before_the_file() {
    let tmp = scratch_path::empty_dir("run_takes_build_flags");
    let out = sisu_run(&tmp)
        .args(["-O2", "--rc-checks", "run/args_none.sisu"])
        .output()
        .expect("sisu starts");
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), "0\n");
    assert_empty(&tmp);
}

/// GIVEN `MIMALLOC_VERBOSE=1`, and `--allocator system` or no allocator flag
/// WHEN `sisu run -e` runs
/// THEN mimalloc starts twice in the default run and once in the `system` run, and both print 1
///
/// `sisu run` links the runtime `--allocator` names: mimalloc by default, which writes
/// `mimalloc: process init` to stderr under `MIMALLOC_VERBOSE=1`, and with `system` a runtime
/// that holds no mimalloc. `sisu` itself runs on mimalloc, so its own start is the other line.
#[test]
fn run_should_link_the_runtime_that_the_allocator_flag_names() {
    let tmp = scratch_path::empty_dir("run_takes_the_allocator_flag");
    for (flags, starts) in [(&[][..], 2), (&["--allocator", "system"], 1)] {
        let out = sisu_run(&tmp)
            .env("MIMALLOC_VERBOSE", "1")
            .args(flags)
            .args(["-e", "fn main() {\n    print(1)\n}\n"])
            .output()
            .expect("sisu starts");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(0), "{flags:?}: {stderr}");
        assert_eq!(String::from_utf8_lossy(&out.stdout), "1\n", "{flags:?}");
        assert_eq!(
            stderr.matches("mimalloc: process init").count(),
            starts,
            "{flags:?}: {stderr}"
        );
    }
    assert_empty(&tmp);
}

/// GIVEN a program with a warning that then panics
/// WHEN `sisu run -e` runs it
/// THEN it exits 101, stderr has the warning and the summary once, and then only the panic of the
/// program
///
/// The warnings and their summary are on stderr before the program starts, and the summary
/// is not written again after it ends.
#[test]
fn run_should_print_the_warnings_and_summary_before_the_program_starts() {
    let tmp = scratch_path::empty_dir("run_prints_warnings_first");
    let out = sisu_run(&tmp)
        .args(["-e", "fn main() { let mut x = 1; panic(\"x is {x}\") }"])
        .output()
        .expect("sisu starts");
    assert_eq!(out.status.code(), Some(101));
    let stderr = String::from_utf8_lossy(&out.stderr);
    let summary = "\nsisu: 1 warning\nsisu: for more on a code, run `sisu explain <code>`: W0002\n";
    let (warning, panic) = stderr.split_once(summary).expect("one summary");
    assert!(warning.starts_with("warning[W0002]: "), "{stderr}");
    assert!(panic.starts_with("sisu: panic at <inline>:1:"), "{stderr}");
    assert_eq!(
        panic.matches("sisu: ").count(),
        1,
        "only the program's own panic follows the summary: {stderr}"
    );
    assert_empty(&tmp);
}

/// GIVEN an inline program that prints its arguments, and one argument
/// WHEN `sisu run -e` runs
/// THEN it exits 0 and prints the argument
#[test]
fn run_should_pass_the_arguments_after_an_inline_program_to_main() {
    let tmp = scratch_path::empty_dir("run_takes_an_inline_program");
    let out = sisu_run(&tmp)
        .args([
            "-e",
            "fn main(args: [string]) { for a in args { print(a) } }",
            "arg",
        ])
        .output()
        .expect("sisu starts");
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "arg\n");
    assert_empty(&tmp);
}

/// GIVEN an inline program that prints its argument count, then `-O2` and `x`
/// WHEN `sisu run -e` runs
/// THEN it prints 2, so the program gets `-O2` as an argument
///
/// As with `python -c`, every argument after the code goes to the program, flags included.
#[test]
fn run_should_pass_flags_after_inline_code_to_the_program() {
    let tmp = scratch_path::empty_dir("run_passes_flags_after_inline_code");
    let out = sisu_run(&tmp)
        .args([
            "-e",
            "fn main(args: [string]) { print(args.len()) }",
            "-O2",
            "x",
        ])
        .output()
        .expect("sisu starts");
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "2\n");
    assert_empty(&tmp);
}

/// GIVEN a program that prints forever, and a reader that leaves after one line
/// WHEN `sisu run -e` runs it
/// THEN it exits with 141, stderr is empty, and the temporary directory is empty
///
/// `sisu run x | head -1`: the program dies of SIGPIPE, as it would run directly, and `sisu`
/// says nothing of its own.
#[test]
fn run_should_let_the_program_die_of_sigpipe_when_stdout_closes() {
    use std::io::{BufRead, BufReader};

    let tmp = scratch_path::empty_dir("run_into_a_closed_pipe");
    let mut child = sisu_run(&tmp)
        .args(["-e", "fn main() { loop { print(1) } }"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("sisu starts");
    let mut line = String::new();
    BufReader::new(child.stdout.take().expect("stdout is piped"))
        .read_line(&mut line)
        .expect("reads a line");
    assert_eq!(line, "1\n");
    let out = child.wait_with_output().expect("sisu runs");
    assert_eq!(out.status.code(), Some(128 + 13));
    assert_eq!(String::from_utf8_lossy(&out.stderr), "");
    assert_empty(&tmp);
}

/// GIVEN two `sisu run` processes of one file at the same time
/// WHEN both run to the end
/// THEN each exits 0 and prints 0, and the temporary directory is empty
///
/// Two `run`s of one file at once each get a directory of their own.
#[test]
fn run_should_give_two_runs_of_one_file_a_directory_each() {
    let tmp = scratch_path::empty_dir("two_runs_at_once");
    let start = || {
        sisu_run(&tmp)
            .arg("run/args_none.sisu")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("sisu starts")
    };
    for child in [start(), start()] {
        let out = child.wait_with_output().expect("sisu runs");
        assert_eq!(
            out.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout), "0\n");
    }
    assert_empty(&tmp);
}

/// GIVEN the program `E0001.sisu`, which has a compile error
/// WHEN `sisu run --format json` runs it
/// THEN it exits 1, stdout is empty, stderr is a diagnostic record and a summary, and the temporary
/// directory is empty
#[test]
fn run_with_json_format_should_run_nothing_when_the_program_has_an_error() {
    let tmp = scratch_path::empty_dir("json_run_with_an_error");
    let out = sisu_run(&tmp)
        .args(["--format", "json", "diagnostics/E0001.sisu"])
        .output()
        .expect("sisu starts");
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
    let stderr = String::from_utf8_lossy(&out.stderr);
    let kinds: Vec<String> = stderr
        .lines()
        .map(|l| {
            let record: serde_json::Value =
                serde_json::from_str(l).unwrap_or_else(|e| panic!("{e}: {l}"));
            record["kind"].as_str().expect("a kind").to_string()
        })
        .collect();
    assert_eq!(kinds, ["diagnostic", "summary"], "{stderr}");
    assert_empty(&tmp);
}

/// GIVEN `run` with no file, and `run -O2` with no file
/// WHEN `sisu` runs
/// THEN it exits 2 with a usage error
#[test]
fn run_should_exit_2_when_no_program_is_given() {
    assert_usage_errors(&[&["run"], &["run", "-O2"]]);
}

/// GIVEN a program that waits for a line on stdin
/// WHEN `sisu run -e` has started it
/// THEN the temporary directory is empty before the program ends, and the program then prints its
/// line
/// and exits 0
///
/// The program's directory is gone while it still runs: `sisu` removes it before it waits.
#[test]
fn run_should_remove_its_directory_while_the_program_still_runs() {
    use std::io::{BufRead, BufReader};
    use std::time::{Duration, Instant};

    let tmp = scratch_path::empty_dir("run_removes_its_directory");
    // `eprint`, not `print`: stdout into a pipe is block-buffered, and `read_line` does not
    // flush it.
    let mut child = sisu_run(&tmp)
        .args([
            "-e",
            "fn main() { eprint(\"ready\"); print(read_line() ?? \"none\") }",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("sisu starts");
    let mut stderr = BufReader::new(child.stderr.take().expect("stderr is piped"));
    let mut line = String::new();
    stderr.read_line(&mut line).expect("reads a line");
    assert_eq!(line, "ready\n");
    // A hang guard, not a measure of speed.
    let deadline = Instant::now() + Duration::from_secs(30);
    while fs::read_dir(&tmp).expect("reads").next().is_some() {
        assert!(
            Instant::now() < deadline,
            "the directory is still there while the program waits for input"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    child
        .stdin
        .take()
        .expect("stdin is piped")
        .write_all(b"line\n")
        .expect("writes stdin");
    let out = child.wait_with_output().expect("sisu runs");
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "line\n");
}

/// GIVEN a `PATH` with no `cc`
/// WHEN `sisu run` runs
/// THEN it exits 1, stdout is empty, stderr says it cannot run `cc`, and the temporary directory is
/// empty
///
/// A link that fails, here because `cc` is not on `PATH`, leaves nothing behind.
#[test]
fn run_should_exit_1_and_leave_nothing_when_the_link_fails() {
    let tmp = scratch_path::empty_dir("run_link_failure_leaves_nothing");
    let out = sisu_run(&tmp)
        .env("PATH", scratch_path::empty_dir("run_link_failure_path"))
        .arg("run/args_none.sisu")
        .output()
        .expect("sisu starts");
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.starts_with("sisu: cannot run cc: "), "{stderr}");
    assert_empty(&tmp);
}

/// GIVEN a umask that takes the write bit of the owner
/// WHEN `sisu run -e` runs
/// THEN it exits 0, prints 42, and leaves the temporary directory empty
///
/// Under a umask that takes the owner's write bit, `run` still makes its directory the
/// owner's, runs the program and leaves nothing behind. `umask 0777` shows the same bug but
/// would make the coverage run's own profile file unreadable.
#[test]
fn run_should_succeed_and_leave_nothing_under_a_restrictive_umask() {
    let tmp = scratch_path::empty_dir("run_under_a_restrictive_umask");
    let out = Command::new("sh")
        .args(["-c", "umask 0200; exec \"$@\"", "sh"])
        .arg(env!("CARGO_BIN_EXE_sisu"))
        .args(["run", "--no-cache", "-e", "fn main() { print(42) }"])
        .env("TMPDIR", &tmp)
        .output()
        .expect("sh starts");
    // Unlocks what a failure leaves, which the next run could not remove.
    assert_eq!(unlock_and_empty(&tmp), 0);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), "42\n");
}

/// A program with one warning, so text output has a summary.
const WARNS: &str = "fn main() { let mut x = 1; print(x) }";

/// The summary `WARNS` gets.
const WARNS_SUMMARY: &str =
    "sisu: 1 warning\nsisu: for more on a code, run `sisu explain <code>`: W0002\n";

/// A `PATH` whose `cc` the environment variable `FAKE_CC` steers, to make `run` fail where it
/// otherwise cannot:
/// - `no-output` writes no executable;
/// - `lock-parent` links with the real `cc`, then takes write permission from the temp dir,
///   so the private directory, empty by then, cannot be removed;
/// - `lock-dir-and-fail` takes write permission from the private directory and fails.
fn fake_cc(name: &str) -> std::ffi::OsString {
    use std::os::unix::fs::PermissionsExt;

    let dir = scratch_path::empty_dir(name);
    let path = std::env::var_os("PATH").unwrap_or_default();
    let real = std::env::split_paths(&path)
        .map(|dir| dir.join("cc"))
        .find(|cc| cc.is_file())
        .expect("cc is on PATH");
    let script = format!(
        "#!/bin/sh\n\
         for arg; do out=$arg; done\n\
         dir=$(dirname \"$out\")\n\
         case $FAKE_CC in\n\
         no-output) exit 0 ;;\n\
         lock-parent) '{}' \"$@\" || exit; chmod 500 \"$(dirname \"$dir\")\" ;;\n\
         lock-dir-and-fail) chmod 500 \"$dir\"; exit 1 ;;\n\
         esac\n",
        real.display()
    );
    let cc = dir.join("cc");
    fs::write(&cc, script).expect("writes");
    fs::set_permissions(&cc, fs::Permissions::from_mode(0o755)).expect("makes it executable");
    std::env::join_paths(std::iter::once(dir).chain(std::env::split_paths(&path)))
        .expect("PATH joins")
}

/// GIVEN a fake `cc` that writes no executable, and a program with a warning
/// WHEN `sisu run` runs, in text format and in JSON format
/// THEN it exits 1 and reports a tool error after the summary, as one text line and as a JSON
/// record
/// AND the temporary directory is empty
///
/// A program that cannot start is a tool error after the summary, in text and in JSON, and
/// its directory is gone.
#[test]
fn run_should_report_a_program_that_cannot_start_after_the_summary() {
    let tmp = scratch_path::empty_dir("run_program_cannot_start");
    let path = fake_cc("run_program_cannot_start_cc");
    let prefix = format!("cannot run {}/sisu-", tmp.display());
    let suffix = "/program: No such file or directory (os error 2)";
    let out = sisu_run(&tmp)
        .env("PATH", &path)
        .env("FAKE_CC", "no-output")
        .args(["-e", WARNS])
        .output()
        .expect("sisu starts");
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
    let stderr = String::from_utf8_lossy(&out.stderr);
    let (_, after) = stderr.split_once(WARNS_SUMMARY).expect("a summary");
    let error = after
        .strip_prefix(&format!("sisu: {prefix}"))
        .unwrap_or_else(|| panic!("{stderr}"));
    assert!(error.ends_with(&format!("{suffix}\n")), "{stderr}");
    assert_eq!(after.lines().count(), 1, "{stderr}");

    let out = sisu_run(&tmp)
        .env("PATH", &path)
        .env("FAKE_CC", "no-output")
        .args(["--format", "json", "-e", WARNS])
        .output()
        .expect("sisu starts");
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    let records: Vec<serde_json::Value> = stderr
        .lines()
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("{e}: {l}")))
        .collect();
    let kinds: Vec<&str> = records
        .iter()
        .map(|r| r["kind"].as_str().expect("a kind"))
        .collect();
    assert_eq!(kinds, ["diagnostic", "summary", "tool_error"], "{stderr}");
    let message = records[2]["message"].as_str().expect("a message");
    assert!(
        message.starts_with(&prefix) && message.ends_with(suffix),
        "{message}"
    );
    assert_empty(&tmp);
}

/// Gives the owner back write permission on `tmp` and what is in it, removes what is in it,
/// and returns how many entries there were.
fn unlock_and_empty(tmp: &Path) -> usize {
    use std::os::unix::fs::PermissionsExt;

    let writable = || fs::Permissions::from_mode(0o700);
    fs::set_permissions(tmp, writable()).expect("unlocks the temp dir");
    let entries: Vec<_> = fs::read_dir(tmp)
        .expect("reads the temp dir")
        .map(|entry| entry.expect("reads an entry").path())
        .collect();
    for entry in &entries {
        fs::set_permissions(entry, writable()).expect("unlocks the entry");
        fs::remove_dir_all(entry).expect("removes the entry");
    }
    entries.len()
}

/// GIVEN a fake `cc` that takes the write permission from the temporary directory, or from the
/// private
/// directory and fails
/// WHEN `sisu run` runs
/// THEN a started program keeps its exit code and the tool error follows the summary
/// AND after a failed link the tool error comes before the summary, after the error of the link
///
/// A private directory that cannot be removed is a tool error: after the summary once the
/// program has started, which still runs and keeps its exit code; before it after a failed
/// link, after the link's own error.
#[test]
fn run_should_report_a_directory_it_cannot_remove_as_a_tool_error() {
    use std::os::unix::fs::MetadataExt;

    let tmp = scratch_path::empty_dir("run_directory_cannot_be_removed");
    if fs::metadata(&tmp).expect("reads metadata").uid() == 0 {
        eprintln!("skipped: root can remove a directory without write permission");
        return;
    }
    let path = fake_cc("run_directory_cannot_be_removed_cc");
    let cannot_remove = format!("sisu: cannot remove {}/sisu-", tmp.display());
    let denied = ": Permission denied (os error 13)";

    let out = sisu_run(&tmp)
        .env("PATH", &path)
        .env("FAKE_CC", "lock-parent")
        .args(["-e", WARNS])
        .output()
        .expect("sisu starts");
    assert_eq!(unlock_and_empty(&tmp), 1);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert_eq!(String::from_utf8_lossy(&out.stdout), "1\n");
    let (_, after) = stderr.split_once(WARNS_SUMMARY).expect("a summary");
    assert!(after.starts_with(&cannot_remove), "{stderr}");
    assert!(after.ends_with(&format!("{denied}\n")), "{stderr}");
    assert_eq!(after.lines().count(), 1, "{stderr}");

    let out = sisu_run(&tmp)
        .env("PATH", &path)
        .env("FAKE_CC", "lock-dir-and-fail")
        .args(["-e", WARNS])
        .output()
        .expect("sisu starts");
    assert_eq!(unlock_and_empty(&tmp), 1);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
    let stderr = String::from_utf8_lossy(&out.stderr);
    let before = stderr
        .strip_suffix(WARNS_SUMMARY)
        .expect("the summary last");
    let tool_errors: Vec<&str> = before.lines().rev().take(2).collect();
    assert_eq!(
        tool_errors[1], "sisu: cc failed: exit status: 1",
        "{stderr}"
    );
    assert!(
        tool_errors[0].starts_with(&cannot_remove) && tool_errors[0].ends_with(denied),
        "{stderr}"
    );
}

/// The enums `E<first>` ... `E31`: each variant `A` holds two of the next enum inline, and `E31`
/// holds two `i64`. A value of `E<n>` is 2^(36 - n) bytes less 8, so the payload of `E<n>` is
/// 2^(36 - n) bytes less 16, and `E3` is the first that is over 4 GiB.
fn enum_chain(first: usize) -> String {
    use std::fmt::Write as _;
    let mut source = String::new();
    for n in first..31 {
        let next = n + 1;
        writeln!(source, "enum E{n} {{\n    End\n    A(E{next}, E{next})\n}}")
            .expect("writing to a `String` should succeed");
    }
    source + "enum E31 {\n    End\n    A(i64, i64)\n}\n"
}

/// The number of lines of `stderr` that start an E0160 error.
fn e0160_errors(stderr: &str) -> usize {
    stderr
        .lines()
        .filter(|line| line.starts_with("error[E0160]"))
        .count()
}

/// GIVEN a chain of 32 enums that each hold two of the next, so that `E3` has a payload of 8 GiB
/// less 16 bytes and `E0` more than that
/// WHEN `sisu check` runs on it
/// THEN it exits 1 with one E0160, at 13:6 on `E3`, the innermost enum over the limit
#[test]
fn check_should_report_one_e0160_on_the_innermost_enum_of_a_chain_of_32_enums() {
    let source = format!("{}fn main() {{\n    print(E0.End)\n}}\n", enum_chain(0));
    let out = check("payload_chain_check", &source);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert_eq!(e0160_errors(&stderr), 1, "{stderr}");
    assert!(stderr.contains("payload_chain_check.sisu:13:6"), "{stderr}");
}

/// GIVEN the chain of 32 enums, and `main` matches on `E0.End`
/// WHEN it is built to LLVM IR
/// THEN it exits 1 with one E0160 at 13:6 and the compiler does not panic
#[test]
fn build_should_report_e0160_and_not_panic_for_a_chain_of_32_enums_that_main_matches() {
    let main = "fn main() {\n    match E0.End {\n        E0.End => print(1)\n        E0.A(_, _) => print(2)\n    }\n}\n";
    let source = format!("{}{main}", enum_chain(0));
    let out = run_on("payload_chain_match", &source, &["build", "--emit", "ir"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert_eq!(e0160_errors(&stderr), 1, "{stderr}");
    assert!(stderr.contains("payload_chain_match.sisu:13:6"), "{stderr}");
    assert!(!stderr.contains("panicked"), "{stderr}");
}

/// GIVEN the chain of 32 enums, a class with a field of `E0`, an array and an optional of `E0`,
/// and a `Result<E1, E1>`
/// WHEN it is built to LLVM IR
/// THEN it exits 1 with one E0160 at 13:6, and no other enum or type is reported
#[test]
fn build_should_report_one_e0160_when_a_class_an_array_an_optional_and_a_result_hold_the_enum() {
    let main = "extend E1: Error {}\nstruct C {\n    e: E0\n}\nfn main() {\n    let c = C(e: E0.End)\n    let xs = [E0.End]\n    let o: E0? = E0.End\n    let r: Result<E1, E1> = Result.Ok(E1.End)\n    print(c.e)\n    print(xs.len())\n    print(o ?? E0.End)\n    print(r)\n}\n";
    let source = format!("{}{main}", enum_chain(0));
    let out = run_on("payload_holders", &source, &["build", "--emit", "ir"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert_eq!(e0160_errors(&stderr), 1, "{stderr}");
    assert_eq!(stderr.matches("error[").count(), 1, "{stderr}");
    assert!(stderr.contains("payload_holders.sisu:13:6"), "{stderr}");
}

/// GIVEN `enum P<T> { End; A(T, T) }` and a `let` whose type nests `P` 32 levels deep
/// WHEN it is checked and then built
/// THEN the check exits 0, and the build exits 1 with one E0160 at 1:6 on `P`, and no panic
#[test]
fn build_should_report_e0160_for_a_generic_enum_that_only_its_instance_makes_large() {
    let nested = format!("{}i64{}", "P<".repeat(32), ">".repeat(32));
    let source = format!(
        "enum P<T> {{\n    End\n    A(T, T)\n}}\nfn main() {{\n    let x: {nested} = P.End\n    print(x)\n}}\n"
    );
    let checked = check("payload_generic_check", &source);
    assert_eq!(checked.status.code(), Some(0), "{checked:?}");
    let out = run_on("payload_generic", &source, &["build", "--emit", "ir"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert_eq!(e0160_errors(&stderr), 1, "{stderr}");
    assert!(stderr.contains("payload_generic.sisu:1:6"), "{stderr}");
    assert!(!stderr.contains("panicked"), "{stderr}");
}

/// GIVEN `enum P<T> { End; A(T, T) }` and a `let` of `P` nested 32 levels deep, set to `P.End`
/// WHEN it is built to LLVM IR
/// THEN the E0160 shows the line of the declaration of `P`, and the line of the `let`.
/// AND it has a second label under `P.End` that says the instance is used here
#[test]
fn build_should_label_a_use_of_an_instance_that_is_too_large() {
    let nested = format!("{}i64{}", "P<".repeat(32), ">".repeat(32));
    let source = format!(
        "enum P<T> {{\n    End\n    A(T, T)\n}}\nfn main() {{\n    let x: {nested} = P.End\n    print(x)\n}}\n"
    );
    let out = run_on("payload_generic_use", &source, &["build", "--emit", "ir"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert_eq!(e0160_errors(&stderr), 1, "{stderr}");
    let written = format!("    let x: {nested} = ");
    let line = format!("6 | {written}P.End");
    // The gutter of a label line has no number, and the label starts under `P.End`.
    let label = format!(
        "  | {}----- the instance is used here",
        " ".repeat(written.len())
    );
    assert!(stderr.contains(&line), "{stderr}");
    assert!(stderr.contains(&label), "{stderr}");
}

/// GIVEN `enum P<T> { End; A(T, T) }` and a `let` of `Result<Result<P^28, i64>, i64>`, where `P^28`
/// is `P` nested 28 levels deep
/// WHEN it is built to LLVM IR
/// THEN it exits 1 with one E0160 at 1:6, whose message says that the instance of `P` can make
/// the payload of the outer `Result` 4 GiB or more, and whose label says that the `Result`
/// holds an instance of the enum inline
#[test]
fn build_should_name_the_result_that_holds_an_instance_of_a_generic_enum() {
    let pairs = format!("{}i64{}", "P<".repeat(28), ">".repeat(28));
    let written = format!("Result<Result<{pairs}, string>, string>");
    // The name of an instance is its enum's name and its arguments, and the argument is a result.
    let holder = format!("Result<{pairs} | string, string>");
    let source = format!(
        "enum P<T> {{\n    End\n    A(T, T)\n}}\nfn main() {{\n    let r: {written} = Result.Err(\"e\")\n    print(r)\n}}\n"
    );
    let out = run_on(
        "payload_result_instance",
        &source,
        &["build", "--emit", "ir"],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert_eq!(e0160_errors(&stderr), 1, "{stderr}");
    assert!(
        stderr.contains("payload_result_instance.sisu:1:6"),
        "{stderr}"
    );
    let message = format!("enum `{pairs}` can make the payload of `{holder}` 4 GiB or more");
    assert!(stderr.contains(&message), "{stderr}");
    let label = format!("`{holder}` holds an instance of this enum inline");
    assert!(stderr.contains(&label), "{stderr}");
}

/// GIVEN `enum P<A, B> { End; Both(A, B) }` and a chain of type aliases `A0`..`A28`
/// WHEN a program that binds an `A28` is built with `--emit ir`
/// THEN it exits 1 with one E0160 whose message names `P<P<...>, P<...>>#`
#[test]
fn e0160_should_name_cut_generic_enum_instance() {
    let mut source =
        String::from("enum P<A, B> {\n    End\n    Both(A, B)\n}\ntype A0 = P<i64, i64>\n");
    for k in 1..=28 {
        use std::fmt::Write as _;
        writeln!(source, "type A{k} = P<A{}, A{}>", k - 1, k - 1)
            .expect("writing to a `String` should succeed");
    }
    source.push_str("fn main() {\n    let x: A28 = P.End\n    print(x)\n}\n");
    let out = run_on(
        "payload_cut_generic_enum",
        &source,
        &["build", "--emit", "ir"],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert_eq!(e0160_errors(&stderr), 1, "{stderr}");
    assert!(stderr.contains("enum `P<P<...>, P<...>>#"), "{stderr}");
}

/// GIVEN a chain of 28 enums, from `E4`, whose payload is 16 bytes under 4 GiB
/// WHEN it is built to LLVM IR
/// THEN it exits 0 and prints the IR
#[test]
fn build_should_accept_a_chain_whose_payload_is_just_under_the_limit() {
    let source = format!("{}fn main() {{\n    print(E4.End)\n}}\n", enum_chain(4));
    let out = run_on("payload_just_under", &source, &["build", "--emit", "ir"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert!(String::from_utf8_lossy(&out.stdout).contains("%sisu.E4 = type"));
}

/// GIVEN enums that hold themselves behind a box: `Tree` holds two `Tree`, and `Chain` a `Chain`
/// WHEN it is built to LLVM IR
/// THEN it exits 0, as a box adds the size of a pointer only
#[test]
fn build_should_accept_an_enum_whose_cycle_is_boxed() {
    let source = "enum Tree {\n    Leaf\n    Node(Tree, Tree, i64, i64)\n}\nenum Chain {\n    Nil\n    Cons(Chain, Tree)\n}\nfn main() {\n    print(Chain.Cons(Chain.Nil, Tree.Leaf))\n}\n";
    let out = run_on("payload_boxed_cycle", source, &["build", "--emit", "ir"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
}

/// The line that gives the number of codegen units, which is not a stage line.
const UNITS_LINE: &str = "timings: codegen units:";

/// The fields of each stage line of `stderr`, the `timings:` lines but the one of codegen units,
/// split at white space.
fn timing_lines(stderr: &str) -> Vec<Vec<&str>> {
    (stderr.lines())
        .filter(|line| line.starts_with("timings:") && !line.starts_with(UNITS_LINE))
        .map(|line| line.split_whitespace().collect())
        .collect()
}

/// Checks the line of codegen units on `stderr`: with `runs_codegen`, exactly one line
/// `timings: codegen units: 1`, after the last stage line and before the `other` line, and else
/// none.
fn assert_units_line(stderr: &str, runs_codegen: bool, what: &str) {
    let lines: Vec<&str> = (stderr.lines())
        .filter(|line| line.starts_with("timings:"))
        .collect();
    let found: Vec<usize> = (0..lines.len())
        .filter(|&at| lines[at].starts_with(UNITS_LINE))
        .collect();
    if !runs_codegen {
        assert_eq!(found, Vec::<usize>::new(), "{what}: {stderr}");
        return;
    }
    let other = lines
        .iter()
        .position(|line| line.split_whitespace().nth(1) == Some("other"))
        .expect("the report has an `other` line");
    assert_eq!(found, [other - 1], "{what}: {stderr}");
    assert_eq!(lines[other - 1], "timings: codegen units: 1", "{what}");
}

/// The stage names on the `timings:` lines of `stderr`, in order.
fn timing_names(stderr: &str) -> Vec<&str> {
    timing_lines(stderr)
        .iter()
        .map(|fields| fields[1])
        .collect()
}

/// The stages the front end times, on `sisu check`.
const FRONT: [&str; 4] = ["lex", "parse", "prelude", "check"];

/// `stages`, then the `other` and `total` lines every report ends with.
fn with_tail<'a>(stages: &[&'a str]) -> Vec<&'a str> {
    [stages, &["other", "total"]].concat()
}

/// The front end's stages, then `rest`, then `other` and `total`.
fn front_then<'a>(rest: &[&'a str]) -> Vec<&'a str> {
    with_tail(&[&FRONT[..], rest].concat())
}

/// Runs `sisu check --timings -e <code>`.
fn check_inline_timings(code: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_sisu"))
        .current_dir(env!("CARGO_TARGET_TMPDIR"))
        .args(["check", "--timings", "-e", code])
        .output()
        .expect("sisu starts")
}

const CLEAN: &str = "fn main() {\n    print(1)\n}\n";

/// GIVEN a program that builds and prints `1`
/// WHEN `sisu build --timings` builds it and the executable runs
/// THEN standard error of the build has one `timings:` line for each stage, and a `prelude` line
/// after parse
/// AND the stages are lex, parse, check, mono, mir, codegen, optimize, object and link
/// AND one line `timings: codegen units: 1` comes after the last stage
/// AND an `other` line and a `total` line come after them
/// AND the executable prints `1`
#[test]
fn build_with_timings_should_report_each_stage_on_stderr() {
    let out = run_on(
        "timings_build",
        CLEAN,
        &["build", "--timings", "-o", "timings_build.exe"],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    let rest = ["mono", "mir", "codegen", "optimize", "object", "link"];
    assert_eq!(timing_names(&stderr), front_then(&rest), "{stderr}");
    assert_units_line(&stderr, true, "build");
    let exe = Path::new(env!("CARGO_TARGET_TMPDIR")).join("timings_build.exe");
    let ran = Command::new(exe).output().expect("the executable starts");
    assert_eq!(String::from_utf8_lossy(&ran.stdout), "1\n");
}

/// GIVEN a program that checks clean
/// WHEN `sisu check --timings` runs on it
/// THEN standard error has `timings:` lines for lex, parse, prelude and check
/// AND an `other` line and a `total` line come after them
/// AND the exit code is 0
#[test]
fn check_with_timings_should_report_the_front_end_only() {
    let out = run_on("timings_check", CLEAN, &["check", "--timings"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert_eq!(timing_names(&stderr), front_then(&[]), "{stderr}");
}

/// The fields after the percent of a `timings:` line, with each rate replaced by `RATE`.
fn throughput<'a>(fields: &[&'a str]) -> Vec<&'a str> {
    let mut after = fields[5..].to_vec();
    for i in 1..after.len() {
        if after[i].ends_with("/s") {
            after[i - 1] = "RATE";
        }
    }
    after
}

/// GIVEN the program `fn main() {`, `    print(1 + 2)`, `}` on 3 lines, which has 12 tokens
/// WHEN `sisu check --timings` runs on it
/// THEN the lex line says `3 lines` and `12 tokens`
/// AND the parse and check lines say `3 lines`
/// AND the same holds when `sisu check --timings -e` runs on the same code
#[test]
fn timings_should_count_the_lines_and_tokens_of_the_users_file_only() {
    let code = "fn main() {\n    print(1 + 2)\n}\n";
    let from_file = run_on("timings_count", code, &["check", "--timings"]);
    let inline = check_inline_timings(code);
    for (how, out) in [("file", from_file), ("-e", inline)] {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let lines = timing_lines(&stderr);
        let lex = [
            "3", "lines", "RATE", "lines/s", "12", "tokens", "RATE", "tokens/s",
        ];
        let rest = ["3", "lines", "RATE", "lines/s"];
        assert_eq!(throughput(&lines[0]), lex, "{how}: {stderr}");
        assert_eq!(throughput(&lines[1]), rest, "{how} parse: {stderr}");
        assert_eq!(throughput(&lines[3]), rest, "{how} check: {stderr}");
    }
}

/// GIVEN an empty file
/// WHEN `sisu check --timings` runs on it
/// THEN the lex line says `0 lines` and `0 tokens`, each with the rate `-`
#[test]
fn timings_should_print_a_dash_rate_when_the_file_is_empty() {
    let out = run_on("timings_empty", "", &["check", "--timings"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let lines = timing_lines(&stderr);
    let expected = ["0", "lines", "-", "lines/s", "0", "tokens", "-", "tokens/s"];
    assert_eq!(lines[0][5..], expected, "{stderr}");
}

/// GIVEN a program that checks clean
/// WHEN `sisu build --emit tir --timings` runs on it
/// THEN standard output is the same as from `sisu build --emit tir`
/// AND standard error has `timings:` lines for lex, parse, prelude, check and mono
#[test]
fn timings_should_not_change_stdout() {
    let plain = run_on("timings_stdout", CLEAN, &["build", "--emit", "tir"]);
    let timed = run_on(
        "timings_stdout",
        CLEAN,
        &["build", "--emit", "tir", "--timings"],
    );
    assert_eq!(plain.status.code(), Some(0));
    assert_eq!(plain.stdout, timed.stdout);
    let stderr = String::from_utf8_lossy(&timed.stderr);
    assert_eq!(timing_names(&stderr), front_then(&["mono"]), "{stderr}");
}

/// GIVEN a program that checks clean
/// WHEN `sisu build --emit <output> --timings` runs on it, for each output `--emit` takes
/// THEN standard error has `timings:` lines for the stages that make `<output>`, and no others
/// AND for `ir` and `ir-raw`, which run codegen, one line `timings: codegen units: 1` comes after
/// the last stage, and for the other outputs there is none
/// AND an `other` line and a `total` line come after them
#[test]
fn emit_with_timings_should_report_the_stages_it_runs() {
    let cases: [(&str, Vec<&str>, bool); 6] = [
        ("tokens", with_tail(&["lex"]), false),
        ("ast", with_tail(&["lex", "parse"]), false),
        ("tir", front_then(&["mono"]), false),
        ("mir", front_then(&["mono", "mir"]), false),
        (
            "ir",
            front_then(&["mono", "mir", "codegen", "optimize"]),
            true,
        ),
        ("ir-raw", front_then(&["mono", "mir", "codegen"]), true),
    ];
    for (stage, names, runs_codegen) in cases {
        let out = run_on(
            "timings_emit",
            CLEAN,
            &["build", "--emit", stage, "--timings"],
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(0), "{stage}: {stderr}");
        assert_eq!(timing_names(&stderr), names, "{stage}: {stderr}");
        assert_units_line(&stderr, runs_codegen, stage);
        // Five fields of time and percent; the lex line adds 8 of throughput, the parse and check
        // lines 4.
        for fields in timing_lines(&stderr) {
            let extra = match fields[1] {
                "lex" => 8,
                "parse" | "check" => 4,
                _ => 0,
            };
            assert_eq!(fields.len(), 5 + extra, "{stage}: {fields:?}");
        }
    }
}

/// GIVEN a program with a type error
/// WHEN `sisu check --timings` runs on it
/// THEN standard error has the diagnostic and `timings:` lines for lex, parse, prelude and check
/// AND the exit code is 1
/// AND the timings come before the summary
/// AND the same holds when `sisu build --emit tir --timings` runs on it
#[test]
fn timings_should_report_the_stages_that_ran_when_the_check_fails() {
    let code = "fn main() {\n    let x: i64 = \"a\"\n}\n";
    for flags in [
        &["check", "--timings"][..],
        &["build", "--emit", "tir", "--timings"],
    ] {
        let out = run_on("timings_fails", code, flags);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{flags:?}: {stderr}");
        assert_eq!(
            timing_names(&stderr),
            front_then(&[]),
            "{flags:?}: {stderr}"
        );
        let diagnostic = at_severity(&stderr, "error").expect("the error is shown");
        let first = stderr.find("timings:").expect("the timings are shown");
        let summary = stderr.find("sisu: 1 error").expect("the summary is shown");
        assert!(diagnostic < first && first < summary, "{flags:?}: {stderr}");
    }
}

/// GIVEN a program that checks clean
/// WHEN `sisu check --timings --format json` runs on it
/// THEN the exit code is 2
/// AND standard error names both flags
/// AND the same holds when `sisu build --emit tir --timings --format json` runs on it
#[test]
fn timings_with_json_format_should_be_a_usage_error() {
    let cases = [
        &["check", "--timings", "--format", "json"][..],
        &["build", "--emit", "tir", "--timings", "--format", "json"],
    ];
    for flags in cases {
        let out = run_on("timings_json", CLEAN, flags);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{flags:?}: {stderr}");
        assert!(stderr.contains("--timings"), "{flags:?}: {stderr}");
        assert!(stderr.contains("--format json"), "{flags:?}: {stderr}");
    }
}

/// The `ms` and percent values of a `timings:` line, from its fields.
fn ms_and_percent(fields: &[&str]) -> (f64, f64) {
    let ms = fields[2].parse().expect("a number of milliseconds");
    let percent = fields[4].trim_end_matches('%').parse().expect("a percent");
    (ms, percent)
}

/// GIVEN a program that builds
/// WHEN `sisu build --emit ir-raw --timings` runs on it
/// THEN the times of the stage lines, the `prelude` line and the `other` line add to the `total`
/// time, within the rounding
/// AND their percents add to 100%, within the rounding
#[test]
fn timings_should_add_up_to_the_total() {
    let out = run_on(
        "timings_sum",
        CLEAN,
        &["build", "--emit", "ir-raw", "--timings"],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    let names = front_then(&["mono", "mir", "codegen"]);
    assert_eq!(timing_names(&stderr), names, "{stderr}");
    let lines = timing_lines(&stderr);
    let (parts, total) = lines.split_at(lines.len() - 1);
    // Each of the `k + 1` values is rounded to one decimal, so it is off by at most 0.05.
    let slack = 0.05 * f64::from(u8::try_from(parts.len() + 1).expect("a few lines"));
    let (ms, percent) = parts
        .iter()
        .map(|fields| ms_and_percent(fields))
        .fold((0.0, 0.0), |(ms, percent), (m, p)| (ms + m, percent + p));
    let (total_ms, _) = ms_and_percent(&total[0]);
    assert!(
        (ms - total_ms).abs() <= slack,
        "{ms} ms of {total_ms}: {stderr}"
    );
    assert!((percent - 100.0).abs() <= slack, "{percent}%: {stderr}");
}

/// GIVEN a program with a string that has no closing quote
/// WHEN `sisu check --timings` runs on it
/// THEN the `timings:` lines start with lex and keep the stage order
/// AND an `other` line and a `total` line come after them
/// AND the exit code is 1
#[test]
fn timings_should_start_with_lex_when_the_lexer_fails() {
    let out = run_on(
        "timings_lex_error",
        "fn main() {\n    print(\"a)\n}\n",
        &["check", "--timings"],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    let names = timing_names(&stderr);
    let order = ["lex", "parse", "prelude", "check", "mono", "other", "total"];
    let places: Vec<_> = (names.iter())
        .map(|name| order.iter().position(|o| o == name).expect("a known stage"))
        .collect();
    assert_eq!(names[0], "lex", "{stderr}");
    assert!(places.is_sorted_by(|a, b| a < b), "{names:?}: {stderr}");
    assert_eq!(names[names.len() - 2..], ["other", "total"], "{stderr}");
}

/// GIVEN a program whose lexer stops, with `print(1]`
/// WHEN `sisu check --timings` runs on it
/// THEN the `timings:` lines are lex, other and total
/// AND the lex line has no lines or tokens
/// AND the exit code is 1
#[test]
fn timings_should_print_no_throughput_when_the_lex_stops() {
    let out = run_on(
        "timings_lex_stops",
        "fn main() {\n    print(1]\n}\n",
        &["check", "--timings"],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert_eq!(timing_names(&stderr), with_tail(&["lex"]), "{stderr}");
    assert_eq!(timing_lines(&stderr)[0].len(), 5, "{stderr}");
}

/// GIVEN a program that runs
/// WHEN `sisu run --timings` runs on it
/// THEN the exit code is 2
/// AND standard error says that `sisu run` does not take `--timings`
/// AND standard error names `sisu build` and `sisu check` as the commands that take it
#[test]
fn run_should_reject_timings() {
    let out = run_on("timings_run", CLEAN, &["run", "--timings"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    assert!(
        stderr.contains(
            "`sisu run` does not take `--timings`; `sisu build` and `sisu check` take it"
        ),
        "{stderr}"
    );
    assert!(!stderr.contains("-- --timings"), "{stderr}");
}

/// GIVEN a program that runs
/// WHEN a command gets a flag of the root command or `sisu run` in any place
/// THEN the exit code is 2
/// AND standard error names the command that takes the flag
/// AND standard error has no `--` tip for the flag
#[test]
fn commands_should_reject_a_root_flag_with_no_tip_for_a_value() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    fs::write(dir.join("root_flag.sisu"), CLEAN).expect("writes");
    let rows: [(&[&str], &str, &str, &str); 7] = [
        (
            &["check", "-v", "root_flag.sisu"],
            "check",
            "-v",
            "`sisu run` takes it",
        ),
        (
            &["check", "--verbose", "root_flag.sisu"],
            "check",
            "--verbose",
            "`sisu run` takes it",
        ),
        (
            &["build", "-V", "root_flag.sisu"],
            "build",
            "-V",
            "only `sisu` with no command takes it",
        ),
        (
            &["run", "--version", "root_flag.sisu"],
            "run",
            "--version",
            "only `sisu` with no command takes it",
        ),
        (
            &["check", "root_flag.sisu", "-v"],
            "check",
            "-v",
            "`sisu run` takes it",
        ),
        (
            &["explain", "-v", "E0001"],
            "explain",
            "-v",
            "`sisu run` takes it",
        ),
        (
            &["check", "-vV", "root_flag.sisu"],
            "check",
            "-v",
            "`sisu run` takes it",
        ),
    ];
    for (args, command, flag, owner) in rows {
        let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
            .current_dir(dir)
            .args(args)
            .output()
            .expect("sisu starts");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {stderr}");
        let want = format!("`sisu {command}` does not take `{flag}`; {owner}");
        assert!(stderr.contains(&want), "{args:?}: {stderr}");
        assert!(
            !stderr.contains(&format!("-- {flag}")),
            "{args:?}: {stderr}"
        );
    }
}

/// GIVEN a program that runs
/// WHEN `sisu run -o out` runs on it
/// THEN the exit code is 2
/// AND standard error says that `sisu run` does not take `-o`
/// AND standard error names `sisu build` as the command that takes it
#[test]
fn run_should_reject_the_output_flag() {
    let out = run_on("output_run", CLEAN, &["run", "-o", "out"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    assert!(
        stderr.contains("`sisu run` does not take `-o`; `sisu build` takes it"),
        "{stderr}"
    );
}

/// GIVEN a program that runs
/// WHEN `sisu check -O2` runs on it
/// THEN the exit code is 2
/// AND standard error says that `sisu check` does not take `-O`
/// AND standard error names `sisu build`, `sisu run` and `sisu test` as the commands that take it
#[test]
fn check_should_reject_an_optimization_level() {
    let out = run_on("level_check", CLEAN, &["check", "-O2"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    assert!(
        stderr.contains(
            "`sisu check` does not take `-O`; `sisu build`, `sisu run` and `sisu test` take it"
        ),
        "{stderr}"
    );
}

/// GIVEN a program that checks
/// WHEN `sisu check hello -- <flag>` runs on it, with each flag that another command takes
/// THEN the exit code is 2
/// AND standard error is clap's text, as the flag after `--` is a value, not a flag
/// AND standard error does not say that `sisu check` does not take the flag
#[test]
fn check_should_keep_clap_text_for_a_flag_after_the_double_dash() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    fs::write(dir.join("after_dashes.sisu"), CLEAN).expect("writes");
    for flag in ["-o", "--emit", "-O2", "--timings"] {
        let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
            .current_dir(dir)
            .args(["check", "after_dashes.sisu", "--", flag])
            .output()
            .expect("sisu starts");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{flag}: {stderr}");
        assert!(
            stderr.contains(&format!("unexpected argument '{flag}'")),
            "{flag}: {stderr}"
        );
        assert!(!stderr.contains("does not take"), "{flag}: {stderr}");
    }
}

/// GIVEN a command that takes no format flag
/// WHEN `sisu explain --format json E0071` runs
/// THEN the exit code is 2
/// AND standard error says that `sisu explain` does not take `--format`
/// AND standard error names `sisu build`, `sisu run`, `sisu check`, `sisu test` and `sisu verify`
/// as the commands that take it
#[test]
fn explain_should_name_every_command_that_takes_the_format_flag() {
    let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .args(["explain", "--format", "json", "E0071"])
        .output()
        .expect("sisu starts");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    assert!(
        stderr.contains(
            "`sisu explain` does not take `--format`; `sisu build`, `sisu run`, `sisu check`, `sisu test` and `sisu verify` take it"
        ),
        "{stderr}"
    );
}

/// GIVEN a program that runs
/// WHEN `sisu run --timing` runs on it, a flag that no command takes
/// THEN the exit code is 2
/// AND standard error is clap's text, which names `--timing` and does not name another command
#[test]
fn run_should_keep_clap_text_for_a_flag_that_no_command_takes() {
    let out = run_on("misspelt_run", CLEAN, &["run", "--timing"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    assert!(
        stderr.contains("unexpected argument '--timing'"),
        "{stderr}"
    );
    assert!(!stderr.contains("does not take"), "{stderr}");
}

/// GIVEN a flag that only some commands take
/// WHEN `sisu --timings` runs with no command
/// THEN the exit code is 2
/// AND standard error is clap's text, which does not name a command
#[test]
fn sisu_should_keep_clap_text_for_a_flag_with_no_command() {
    let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .arg("--timings")
        .output()
        .expect("sisu starts");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    assert!(
        stderr.contains("unexpected argument '--timings'"),
        "{stderr}"
    );
    assert!(!stderr.contains("does not take"), "{stderr}");
}

/// GIVEN a program that runs
/// WHEN `sisu --timings build` runs on it, with the flag before the command's name
/// THEN the exit code is 2
/// AND standard error does not say that `sisu build` does not take `--timings`
#[test]
fn build_should_not_reject_a_flag_that_it_takes_when_the_flag_is_misplaced() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    fs::write(dir.join("misplaced_build.sisu"), CLEAN).expect("writes");
    let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .current_dir(dir)
        .args(["--timings", "build", "misplaced_build.sisu"])
        .output()
        .expect("sisu starts");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    assert!(!stderr.contains("does not take"), "{stderr}");
}

/// GIVEN a build whose output is in a directory that does not exist
/// WHEN `sisu build --timings` runs on it
/// THEN standard error says the directory does not exist
/// AND the `timings:` lines are other and total
/// AND the exit code is 1
#[test]
fn timings_should_report_other_and_total_when_the_build_fails_before_the_compile() {
    let out = run_on(
        "timings_no_dir",
        CLEAN,
        &["build", "--timings", "-o", "timings_absent_dir/x"],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("does not exist"), "{stderr}");
    assert_eq!(timing_names(&stderr), with_tail(&[]), "{stderr}");
}

/// GIVEN `--help`, `--emit llvm-raw` on broken code, and `build` on a missing input file
/// WHEN `sisu` runs each command
/// THEN `--help` succeeds on stdout and the two failing builds exit with code 1
#[test]
fn cli_should_handle_help_missing_build_input_and_failed_raw_ir_emit() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let help = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .arg("--help")
        .output()
        .expect("sisu starts");
    assert!(help.status.success());
    assert_ne!(help.stdout, b"");

    fs::write(dir.join("broken_raw_ir.sisu"), "fn main() { missing }\n").expect("writes");
    let raw_err = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .current_dir(dir)
        .args(["build", "--emit", "ir-raw", "broken_raw_ir.sisu"])
        .output()
        .expect("sisu starts");
    assert_eq!(raw_err.status.code(), Some(1));

    let missing = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .current_dir(dir)
        .args([
            "build",
            "does_not_exist_cli_test.sisu",
            "-o",
            "missing_input_out",
        ])
        .output()
        .expect("sisu starts");
    assert_eq!(missing.status.code(), Some(1));
}

/// GIVEN `add(mut s.xs, 1)` on a struct field
/// WHEN it is built with `--emit mir` with and without `--no-take`
/// THEN the build with the flag shows a `copy` of `s.xs` and no `take` before the call
/// AND the build without the flag shows a `take` of `s.xs` and no `copy`
#[test]
fn no_take_flag_should_lower_the_copy() {
    let source = "struct S { xs: [i64] }\n\
                  fn add(mut xs: [i64], n: i64) { xs.push(n) }\n\
                  fn main() {\n    let mut s = S(xs: [1])\n    add(mut s.xs, 1)\n    print(s.xs)\n}\n";
    let with_take = run_on("no_take_default", source, &["build", "--emit", "mir"]);
    assert!(
        with_take.status.success(),
        "{}",
        String::from_utf8_lossy(&with_take.stderr)
    );
    let take_mir = String::from_utf8_lossy(&with_take.stdout);
    let call_at = take_mir.find("call add(").expect("calls add");
    assert!(take_mir[..call_at].contains("= take s#0.xs"), "{take_mir}");
    assert!(!take_mir[..call_at].contains("= copy s#0.xs"), "{take_mir}");

    let with_flag = run_on(
        "no_take_off",
        source,
        &["build", "--emit", "mir", "--no-take"],
    );
    assert!(
        with_flag.status.success(),
        "{}",
        String::from_utf8_lossy(&with_flag.stderr)
    );
    let copy_mir = String::from_utf8_lossy(&with_flag.stdout);
    let call_at = copy_mir.find("call add(").expect("calls add");
    assert!(copy_mir[..call_at].contains("= copy s#0.xs"), "{copy_mir}");
    assert!(!copy_mir[..call_at].contains("= take s#0.xs"), "{copy_mir}");
}

/// GIVEN `@inline; fn f() -> i64 { 1 } fn main() { print(f()) }` and
/// `fn _a() {} @inline; fn b() {} fn main() { b() }`
/// WHEN `sisu run -e` runs each
/// THEN both exit 0 and the first prints `1`
#[test]
fn sisu_run_e_should_accept_an_attribute_and_a_semicolon() {
    let tmp = scratch_path::empty_dir("run_e_attribute_semicolon");
    for (src, want) in [
        (
            "@inline; fn f() -> i64 { 1 } fn main() { print(f()) }",
            "1\n",
        ),
        ("fn _a() {} @inline; fn b() {} fn main() { b() }", ""),
    ] {
        let out = sisu_run(&tmp)
            .args(["-e", src])
            .output()
            .expect("sisu starts");
        assert_eq!(
            out.status.code(),
            Some(0),
            "{src}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout), want, "{src}");
    }
    assert_empty(&tmp);
}

/// GIVEN a program that calls a `@deprecated` function
/// WHEN `sisu build` compiles it and the binary runs
/// THEN the build exits 0 with the deprecation warning on stderr, and the binary prints the output
#[test]
fn build_should_warn_about_a_deprecated_call_and_run() {
    let tmp = scratch_path::empty_dir("build_deprecated_call");
    let src = tmp.join("deprecated.sisu");
    let bin = tmp.join("deprecated");
    fs::write(
        &src,
        "@deprecated(reason: \"use new_fn\")\nfn old_fn() -> i64 { 42 }\nfn main() { print(old_fn()) }\n",
    )
    .expect("writes source");
    let build = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .arg("build")
        .arg(&src)
        .arg("-o")
        .arg(&bin)
        .output()
        .expect("sisu starts");
    assert_eq!(build.status.code(), Some(0));
    let stderr = String::from_utf8_lossy(&build.stderr);
    assert!(stderr.contains("W0017"), "stderr: {stderr}");
    assert!(stderr.contains("use new_fn"), "stderr: {stderr}");
    let run = Command::new(&bin).output().expect("binary starts");
    assert_eq!(run.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&run.stdout), "42\n");
}

/// GIVEN a file with `fn main() {}` and a `@test` function containing a type error
/// WHEN `sisu build` runs on it
/// THEN it exits non-zero and reports E0032 inside the test function
#[test]
fn build_should_fail_when_test_function_has_type_error() {
    let tmp = scratch_path::empty_dir("build_test_type_error");
    let src = tmp.join("bad_test.sisu");
    let bin = tmp.join("bad_test");
    fs::write(
        &src,
        "fn main() {}\n@test\nfn t() { let _x: i64 = \"bad\" }\n",
    )
    .expect("writes source");
    let build = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .arg("build")
        .arg(&src)
        .arg("-o")
        .arg(&bin)
        .output()
        .expect("sisu starts");
    assert_eq!(build.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&build.stderr);
    assert!(stderr.contains("E0032"), "stderr: {stderr}");
}

/// GIVEN a file with a `@test` function and no `main` function
/// WHEN `sisu build` runs on it
/// THEN it exits non-zero and reports E0028
#[test]
fn build_should_require_main_on_test_only_file() {
    let tmp = scratch_path::empty_dir("build_test_no_main");
    let src = tmp.join("only_test.sisu");
    let bin = tmp.join("only_test");
    fs::write(&src, "@test\nfn t() { assert(true) }\n").expect("writes source");
    let build = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .arg("build")
        .arg(&src)
        .arg("-o")
        .arg(&bin)
        .output()
        .expect("sisu starts");
    assert_eq!(build.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&build.stderr);
    assert!(stderr.contains("E0028"), "stderr: {stderr}");
}

/// GIVEN a file with a `@test` function and an unused generic chain exceeding the mono limit
/// WHEN `sisu build` runs on it
/// THEN it exits non-zero and reports E0163
#[test]
fn adding_test_should_not_hide_mono_error_in_unused_function() {
    let tmp = scratch_path::empty_dir("build_test_unused_mono_error");
    let src = tmp.join("mono_err.sisu");
    let bin = tmp.join("mono_err");
    let mut source = String::from("@test\nfn t() {}\nfn g1<T>(x: i64) -> i64 { x + 1 }\n");
    for k in 2..=17 {
        use std::fmt::Write as _;
        let prev = k - 1;
        writeln!(
            source,
            "fn g{k}<T>(x: i64) -> i64 {{ g{prev}<[T]>(x) + g{prev}<T?>(x) }}"
        )
        .expect("writes source");
    }
    source.push_str("fn _unused() { print(g17<i64>(0)) }\nfn main() {}\n");
    fs::write(&src, source).expect("writes source");
    let build = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .arg("build")
        .arg(&src)
        .arg("-o")
        .arg(&bin)
        .output()
        .expect("sisu starts");
    assert_eq!(build.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&build.stderr);
    assert!(stderr.contains("E0163"), "stderr: {stderr}");
}

/// GIVEN an inline program that prints 1
/// WHEN `sisu run` runs with `--format json` and either `--verbose` or `-v`
/// THEN the exit code is 2
/// AND standard error says that `--verbose` does not work with `--format json`
#[test]
fn run_should_reject_verbose_with_json_format() {
    for flag in ["--verbose", "-v"] {
        let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
            .current_dir(env!("CARGO_TARGET_TMPDIR"))
            .args([
                "run",
                flag,
                "--format",
                "json",
                "-e",
                "fn main() { print(1) }",
            ])
            .output()
            .expect("sisu starts");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{flag}: {stderr}");
        assert!(
            stderr.contains("`--verbose` does not work with `--format json`"),
            "{flag}: {stderr}"
        );
    }
}

/// GIVEN commands other than `sisu run`
/// WHEN they get `--no-cache` or `-v`
/// THEN the exit code is 2 and standard error names `sisu run` as the command that takes it
/// AND `sisu -vV` still exits 0 and prints `commit:`, `host:`, and `llvm:`
#[test]
fn run_cache_flags_should_be_rejected_by_other_commands() {
    let rows: [(&[&str], &str, &str); 3] = [
        (&["build", "--no-cache"], "build", "--no-cache"),
        (&["check", "--no-cache"], "check", "--no-cache"),
        (&["build", "-v"], "build", "-v"),
    ];
    for (args, command, flag) in rows {
        let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
            .current_dir(env!("CARGO_TARGET_TMPDIR"))
            .args(args)
            .output()
            .expect("sisu starts");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {stderr}");
        let want = format!("`sisu {command}` does not take `{flag}`; `sisu run` takes it");
        assert!(stderr.contains(&want), "{args:?}: {stderr}");
    }
    let version = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .arg("-vV")
        .output()
        .expect("sisu starts");
    let stdout = String::from_utf8_lossy(&version.stdout);
    let stderr = String::from_utf8_lossy(&version.stderr);
    assert_eq!(version.status.code(), Some(0), "{stderr}");
    assert!(stdout.contains("commit: "), "{stdout}");
    assert!(stdout.contains("host: "), "{stdout}");
    assert!(stdout.contains("llvm: "), "{stdout}");
}

/// GIVEN an inline program that prints `args.len()`
/// WHEN `sisu run -e` runs with trailing `-v` and `--no-cache`
/// THEN the exit code is 0 and standard output is `2`
#[test]
fn run_should_pass_trailing_cache_flags_to_main() {
    let cache = scratch_path::empty_dir("run_trailing_cache_flags_cache");
    let tmp = scratch_path::empty_dir("run_trailing_cache_flags_tmp");
    let out = Command::new(env!("CARGO_BIN_EXE_sisu"))
        .current_dir(env!("CARGO_TARGET_TMPDIR"))
        .env("SISU_CACHE_DIR", &cache)
        .env("TMPDIR", &tmp)
        .args([
            "run",
            "-e",
            "fn main(args: [string]) { print(args.len()) }",
            "-v",
            "--no-cache",
        ])
        .output()
        .expect("sisu starts");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert_eq!(String::from_utf8_lossy(&out.stdout), "2\n", "{stderr}");
}

/// Returns sorted entry names in `cache/run`, or an empty list when `cache/run` is absent.
fn cache_entries(cache: &Path) -> Vec<std::ffi::OsString> {
    let run_dir = cache.join("run");
    let Ok(read) = fs::read_dir(&run_dir) else {
        return Vec::new();
    };
    let mut names: Vec<_> = read
        .map(|entry| entry.expect("reads cache entry").file_name())
        .collect();
    names.sort();
    names
}

/// Asserts that `cache/run` holds no `.tmp-sisu-*` staging entries.
fn assert_no_staging_dirs(cache: &Path) {
    let left: Vec<_> = cache_entries(cache)
        .into_iter()
        .filter(|name| name.to_string_lossy().starts_with(".tmp-sisu-"))
        .collect();
    assert!(
        left.is_empty(),
        "staging directories left in {}: {left:?}",
        cache.join("run").display()
    );
}

/// Creates a `PATH` prefix with a custom `cc` shell script body.
fn custom_cc(name: &str, body: &str) -> std::ffi::OsString {
    use std::os::unix::fs::PermissionsExt;

    let dir = scratch_path::empty_dir(name);
    let path = std::env::var_os("PATH").unwrap_or_default();
    let real = std::env::split_paths(&path)
        .map(|dir| dir.join("cc"))
        .find(|cc| cc.is_file())
        .expect("cc is on PATH");
    let script = format!("#!/bin/sh\nREAL_CC='{}'\n{body}\n", real.display());
    let cc = dir.join("cc");
    fs::write(&cc, script).expect("writes fake cc");
    fs::set_permissions(&cc, fs::Permissions::from_mode(0o755)).expect("sets fake cc mode");
    std::env::join_paths(std::iter::once(dir).chain(std::env::split_paths(&path)))
        .expect("PATH joins")
}

/// GIVEN a clean Sisu file and an empty `SISU_CACHE_DIR`
/// WHEN `sisu run` runs once with `cc` on `PATH` and again with empty `PATH` and absent `TMPDIR`
/// THEN both runs exit 0 and print the expected output
/// AND the cache directory holds one mode `0o700` executable and no `.tmp-sisu-*` entries
#[test]
fn run_cached_file_should_hit_without_cc_or_temp_dir() {
    use std::os::unix::fs::PermissionsExt;

    let real_cache = scratch_path::empty_dir("run_cached_file_symlink_target");
    fs::set_permissions(&real_cache, fs::Permissions::from_mode(0o700))
        .expect("sets target cache mode");
    let sym_root = scratch_path::empty_dir("run_cached_file_symlink_root");
    let sym_cache = sym_root.join("cache");
    std::os::unix::fs::symlink(&real_cache, &sym_cache).expect("links cache directory");

    let cases = [
        ("direct", scratch_path::empty_dir("run_cached_file_direct")),
        ("symlink", sym_cache),
    ];
    for (label, cache) in cases {
        let tmp = scratch_path::empty_dir(&format!("run_cached_file_{label}_tmp"));
        let src_dir = scratch_path::empty_dir(&format!("run_cached_file_{label}_src"));
        let src = src_dir.join("hello.sisu");
        fs::write(&src, "fn main() { print(\"hello\") }\n").expect("writes source");

        let first = sisu_run_cached(&cache, &tmp)
            .arg(&src)
            .output()
            .expect("sisu starts");
        let first_err = String::from_utf8_lossy(&first.stderr);
        assert_eq!(first.status.code(), Some(0), "{label}: {first_err}");
        assert_eq!(String::from_utf8_lossy(&first.stdout), "hello\n", "{label}");
        assert_eq!(first_err, "", "{label}");

        let entries = cache_entries(&cache);
        assert_eq!(entries.len(), 1, "{label}: {entries:?}");
        assert_no_staging_dirs(&cache);
        let exe_meta =
            fs::symlink_metadata(cache.join("run").join(&entries[0])).expect("reads cached exe");
        assert!(exe_meta.is_file(), "{label}");
        assert_eq!(exe_meta.permissions().mode() & 0o777, 0o700, "{label}");

        let missing_tmp = tmp.join("absent");
        let second = sisu_run_cached(&cache, &missing_tmp)
            .env("PATH", "")
            .arg(&src)
            .output()
            .expect("sisu starts");
        let second_err = String::from_utf8_lossy(&second.stderr);
        assert_eq!(second.status.code(), Some(0), "{label}: {second_err}");
        assert_eq!(
            String::from_utf8_lossy(&second.stdout),
            "hello\n",
            "{label}"
        );
        assert_eq!(second_err, "", "{label}");
        assert_eq!(cache_entries(&cache), entries, "{label}");
        assert_empty(&tmp);
    }
}

/// GIVEN a clean inline program and an empty `SISU_CACHE_DIR`
/// WHEN `sisu run -e` runs once with `cc` on `PATH` and again with an empty `PATH`
/// THEN both runs exit 0 and print the expected output
/// AND the cache directory holds one executable file
#[test]
fn run_cached_inline_program_should_hit_without_cc() {
    let cache = scratch_path::empty_dir("run_cached_inline_cache");
    let tmp = scratch_path::empty_dir("run_cached_inline_tmp");
    let code = "fn main() { print(42) }";

    let first = sisu_run_cached(&cache, &tmp)
        .args(["-e", code])
        .output()
        .expect("sisu starts");
    let first_err = String::from_utf8_lossy(&first.stderr);
    assert_eq!(first.status.code(), Some(0), "{first_err}");
    assert_eq!(String::from_utf8_lossy(&first.stdout), "42\n");

    let second = sisu_run_cached(&cache, &tmp)
        .env("PATH", "")
        .args(["-e", code])
        .output()
        .expect("sisu starts");
    let second_err = String::from_utf8_lossy(&second.stderr);
    assert_eq!(second.status.code(), Some(0), "{second_err}");
    assert_eq!(String::from_utf8_lossy(&second.stdout), "42\n");

    assert_eq!(cache_entries(&cache).len(), 1);
    assert_no_staging_dirs(&cache);
}

/// GIVEN a clean Sisu file that prints its first argument, cached in `SISU_CACHE_DIR`
/// WHEN `sisu run` runs with `alpha`, `--format json` and `beta`, and `-v` and `gamma` without
/// `PATH`
/// THEN all three exit 0 and print `alpha`, `beta`, and `gamma`
/// AND `--format json` prints one clean summary and `-v` logs `sisu: cache: hit`
/// AND the cache directory still holds one executable file
#[test]
fn run_cache_should_reuse_entry_across_args_format_and_verbose() {
    let cache = scratch_path::empty_dir("run_cache_reuse_cache");
    let tmp = scratch_path::empty_dir("run_cache_reuse_tmp");
    let src_dir = scratch_path::empty_dir("run_cache_reuse_src");
    let src = src_dir.join("echo.sisu");
    fs::write(&src, "fn main(args: [string]) { print(args[0]) }\n").expect("writes source");

    let warm = sisu_run_cached(&cache, &tmp)
        .arg(&src)
        .arg("warmup")
        .output()
        .expect("sisu starts");
    assert_eq!(
        warm.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&warm.stderr)
    );

    let plain = sisu_run_cached(&cache, &tmp)
        .env("PATH", "")
        .arg(&src)
        .arg("alpha")
        .output()
        .expect("sisu starts");
    assert_eq!(plain.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&plain.stdout), "alpha\n");
    assert_eq!(String::from_utf8_lossy(&plain.stderr), "");

    let json = sisu_run_cached(&cache, &tmp)
        .env("PATH", "")
        .args(["--format", "json"])
        .arg(&src)
        .arg("beta")
        .output()
        .expect("sisu starts");
    assert_eq!(json.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&json.stdout), "beta\n");
    let json_err = String::from_utf8_lossy(&json.stderr);
    let lines: Vec<_> = json_err.lines().collect();
    assert_eq!(lines.len(), 1, "{json_err}");
    let summary: serde_json::Value =
        serde_json::from_str(lines[0]).expect("stderr should hold JSON summary");
    assert_eq!(summary["kind"], "summary");
    assert_eq!(summary["errors"], 0);
    assert_eq!(summary["warnings"], 0);

    let verbose = sisu_run_cached(&cache, &tmp)
        .env("PATH", "")
        .arg("-v")
        .arg(&src)
        .arg("gamma")
        .output()
        .expect("sisu starts");
    assert_eq!(verbose.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&verbose.stdout), "gamma\n");
    let verbose_err = String::from_utf8_lossy(&verbose.stderr);
    assert!(verbose_err.contains("sisu: cache: hit "), "{verbose_err}");
    assert_eq!(cache_entries(&cache).len(), 1);
}

/// GIVEN a cached program in `SISU_CACHE_DIR`
/// WHEN its source bytes, file path, or inline kind changes
/// THEN each change misses the cache and matches the new input output
#[test]
fn run_cache_should_invalidate_on_source_path_and_kind_changes() {
    let tmp = scratch_path::empty_dir("run_cache_src_tmp");
    let src_dir = scratch_path::empty_dir("run_cache_src_files");

    let edit_cache = scratch_path::empty_dir("run_cache_edit_cache");
    let edited = src_dir.join("edit.sisu");
    fs::write(&edited, "fn main() { print(\"one\") }\n").expect("writes first version");
    let out1 = sisu_run_cached(&edit_cache, &tmp)
        .arg(&edited)
        .output()
        .expect("sisu starts");
    assert_eq!(String::from_utf8_lossy(&out1.stdout), "one\n");
    fs::write(&edited, "fn main() { print(\"two\") }\n").expect("writes second version");
    let out2 = sisu_run_cached(&edit_cache, &tmp)
        .arg(&edited)
        .output()
        .expect("sisu starts");
    assert_eq!(String::from_utf8_lossy(&out2.stdout), "two\n");
    assert_eq!(cache_entries(&edit_cache).len(), 2);

    let path_cache = scratch_path::empty_dir("run_cache_path_cache");
    let panic_src = "fn main() { let a = [1]; print(a[5]) }\n";
    let p1 = src_dir.join("p1.sisu");
    let p2 = src_dir.join("p2.sisu");
    fs::write(&p1, panic_src).expect("writes p1");
    fs::write(&p2, panic_src).expect("writes p2");
    let panic1 = sisu_run_cached(&path_cache, &tmp)
        .arg(&p1)
        .output()
        .expect("sisu starts");
    assert!(!panic1.status.success());
    let panic2 = sisu_run_cached(&path_cache, &tmp)
        .arg(&p2)
        .output()
        .expect("sisu starts");
    assert!(!panic2.status.success());
    let panic2_err = String::from_utf8_lossy(&panic2.stderr);
    assert!(panic2_err.contains("p2.sisu"), "{panic2_err}");
    assert_eq!(cache_entries(&path_cache).len(), 2);

    let kind_cache = scratch_path::empty_dir("run_cache_kind_cache");
    let same = "fn main() { print(\"same\") }";
    fs::write(src_dir.join("<inline>"), same).expect("writes file named <inline>");
    let file_run = sisu_run_cached(&kind_cache, &tmp)
        .current_dir(&src_dir)
        .arg("<inline>")
        .output()
        .expect("sisu starts");
    assert_eq!(file_run.status.code(), Some(0));
    let inline_run = sisu_run_cached(&kind_cache, &tmp)
        .args(["-e", same])
        .output()
        .expect("sisu starts");
    assert_eq!(inline_run.status.code(), Some(0));
    assert_eq!(cache_entries(&kind_cache).len(), 2);
}

/// GIVEN a clean program cached at default `-O0`
/// WHEN `sisu run` runs with `-O2`, `-O3`, `--rc-checks`, `--codegen-units 2`, and `--no-take`
/// THEN each flag produces its own cached executable
#[test]
fn run_cache_should_invalidate_on_codegen_and_opt_flags() {
    let cache = scratch_path::empty_dir("run_cache_flags_cache");
    let tmp = scratch_path::empty_dir("run_cache_flags_tmp");
    let code = "fn main() { print(1) }";

    let variants: [&[&str]; 6] = [
        &[],
        &["-O2"],
        &["-O3"],
        &["--rc-checks"],
        &["--codegen-units", "2"],
        &["--no-take"],
    ];
    for (idx, flags) in variants.into_iter().enumerate() {
        let out = sisu_run_cached(&cache, &tmp)
            .args(flags)
            .args(["-e", code])
            .output()
            .expect("sisu starts");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(0), "{flags:?}: {stderr}");
        assert_eq!(String::from_utf8_lossy(&out.stdout), "1\n", "{flags:?}");
        assert_eq!(cache_entries(&cache).len(), idx + 1, "{flags:?}");
    }
}

/// GIVEN a clean program cached with default allocator and linker
/// WHEN `sisu run` runs with `--allocator system`, `--linker lld`, or `--sanitize address`
/// THEN each flag produces its own cached executable
#[test]
fn run_cache_should_invalidate_on_allocator_linker_and_sanitizer() {
    let cache = scratch_path::empty_dir("run_cache_backend_cache");
    let tmp = scratch_path::empty_dir("run_cache_backend_tmp");
    let code = "fn main() { print(1) }";

    let mut expected = 0usize;
    let base = sisu_run_cached(&cache, &tmp)
        .args(["-e", code])
        .output()
        .expect("sisu starts");
    assert_eq!(base.status.code(), Some(0));
    expected += 1;
    assert_eq!(cache_entries(&cache).len(), expected);

    let system = sisu_run_cached(&cache, &tmp)
        .args(["--allocator", "system", "-e", code])
        .output()
        .expect("sisu starts");
    assert_eq!(
        system.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&system.stderr)
    );
    expected += 1;
    assert_eq!(cache_entries(&cache).len(), expected);

    if cfg!(target_os = "linux") {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let lld_path = std::env::join_paths(
            std::iter::once(Path::new(env!("LLVM_SYS_231_PREFIX")).join("bin"))
                .chain(std::env::split_paths(&path)),
        )
        .expect("PATH joins");
        let lld = sisu_run_cached(&cache, &tmp)
            .env("PATH", &lld_path)
            .args(["--linker", "lld", "-e", code])
            .output()
            .expect("sisu starts");
        assert_eq!(
            lld.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&lld.stderr)
        );
        expected += 1;
        assert_eq!(cache_entries(&cache).len(), expected);

        let asan = sisu_run_cached(&cache, &tmp)
            .args(["--sanitize", "address", "-e", code])
            .output()
            .expect("sisu starts");
        assert_eq!(
            asan.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&asan.stderr)
        );
        expected += 1;
        assert_eq!(cache_entries(&cache).len(), expected);
    }
}

/// GIVEN isolated compiler and runtime archive pairs in scratch directories
/// WHEN either the copied runtime archive or the copied compiler binary changes mtime
/// THEN the next `sisu run` misses the cache and stores a second executable
#[test]
fn run_cache_should_invalidate_on_compiler_or_runtime_stamp_change() {
    use std::time::{Duration, SystemTime};

    let real_sisu = Path::new(env!("CARGO_BIN_EXE_sisu"));
    let real_rt = real_sisu.with_file_name("libsisu_runtime_mimalloc.a");
    let code = "fn main() { print(9) }";
    let tmp = scratch_path::empty_dir("run_cache_stamp_tmp");

    let bump_mtime = |path: &Path| {
        let next = fs::metadata(path)
            .expect("reads metadata")
            .modified()
            .unwrap_or(SystemTime::UNIX_EPOCH)
            + Duration::from_secs(10);
        let file = fs::File::options()
            .write(true)
            .open(path)
            .expect("opens copy for mtime update");
        file.set_modified(next).expect("updates mtime");
    };

    // Copy only the runtime archive and hard-link sisu so target/debug mtimes never change.
    let rt_dir = scratch_path::empty_dir("run_cache_stamp_rt_bin");
    let rt_cache = scratch_path::empty_dir("run_cache_stamp_rt_cache");
    let rt_sisu = rt_dir.join("sisu");
    let rt_copy = rt_dir.join("libsisu_runtime_mimalloc.a");
    fs::hard_link(real_sisu, &rt_sisu).expect("hard-links sisu");
    fs::copy(&real_rt, &rt_copy).expect("copies runtime archive");
    let out1 = Command::new(&rt_sisu)
        .current_dir(env!("CARGO_TARGET_TMPDIR"))
        .env("SISU_CACHE_DIR", &rt_cache)
        .env("TMPDIR", &tmp)
        .args(["run", "-e", code])
        .output()
        .expect("sisu starts");
    assert_eq!(out1.status.code(), Some(0));
    bump_mtime(&rt_copy);
    let out2 = Command::new(&rt_sisu)
        .current_dir(env!("CARGO_TARGET_TMPDIR"))
        .env("SISU_CACHE_DIR", &rt_cache)
        .env("TMPDIR", &tmp)
        .args(["run", "-e", code])
        .output()
        .expect("sisu starts");
    assert_eq!(out2.status.code(), Some(0));
    assert_eq!(cache_entries(&rt_cache).len(), 2, "runtime stamp pair");

    // Copy only sisu and hard-link the runtime archive so target/debug mtimes never change.
    let cc_dir = scratch_path::empty_dir("run_cache_stamp_cc_bin");
    let cc_cache = scratch_path::empty_dir("run_cache_stamp_cc_cache");
    let cc_copy = cc_dir.join("sisu");
    let cc_rt = cc_dir.join("libsisu_runtime_mimalloc.a");
    fs::copy(real_sisu, &cc_copy).expect("copies sisu");
    fs::hard_link(&real_rt, &cc_rt).expect("hard-links runtime archive");
    let out3 = Command::new(&cc_copy)
        .current_dir(env!("CARGO_TARGET_TMPDIR"))
        .env("SISU_CACHE_DIR", &cc_cache)
        .env("TMPDIR", &tmp)
        .args(["run", "-e", code])
        .output()
        .expect("sisu starts");
    assert_eq!(out3.status.code(), Some(0));
    bump_mtime(&cc_copy);
    let out4 = Command::new(&cc_copy)
        .current_dir(env!("CARGO_TARGET_TMPDIR"))
        .env("SISU_CACHE_DIR", &cc_cache)
        .env("TMPDIR", &tmp)
        .args(["run", "-e", code])
        .output()
        .expect("sisu starts");
    assert_eq!(out4.status.code(), Some(0));
    assert_eq!(cache_entries(&cc_cache).len(), 2, "compiler stamp pair");
}

/// GIVEN a Sisu program with warning W0002 and an empty `SISU_CACHE_DIR`
/// WHEN `sisu run` runs it twice
/// THEN both runs exit 0 and print the warning, summary, and program output
/// AND the cache directory holds zero cached executables
#[test]
fn run_with_warning_should_skip_cache() {
    let cache = scratch_path::empty_dir("run_warning_skip_cache");
    let tmp = scratch_path::empty_dir("run_warning_skip_tmp");

    for _ in 0..2 {
        let out = sisu_run_cached(&cache, &tmp)
            .args(["-e", WARNS])
            .output()
            .expect("sisu starts");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(0), "{stderr}");
        assert_eq!(String::from_utf8_lossy(&out.stdout), "1\n");
        assert!(stderr.contains("W0002"), "{stderr}");
        assert!(stderr.contains(WARNS_SUMMARY), "{stderr}");
    }
    assert_eq!(cache_entries(&cache), Vec::<std::ffi::OsString>::new());
}

/// GIVEN a clean Sisu program and an empty `SISU_CACHE_DIR`
/// WHEN `sisu run --no-cache` runs it
/// THEN it exits 0, prints the output, and leaves the cache empty
/// AND after caching, `sisu run --no-cache` without `PATH` fails to run `cc`
#[test]
fn run_with_no_cache_should_bypass_lookup_and_storage() {
    let cache = scratch_path::empty_dir("run_no_cache_bypass_cache");
    let tmp = scratch_path::empty_dir("run_no_cache_bypass_tmp");
    let code = "fn main() { print(7) }";

    let first = sisu_run_cached(&cache, &tmp)
        .args(["--no-cache", "-e", code])
        .output()
        .expect("sisu starts");
    assert_eq!(first.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&first.stdout), "7\n");
    assert_eq!(cache_entries(&cache), Vec::<std::ffi::OsString>::new());

    let warm = sisu_run_cached(&cache, &tmp)
        .args(["-e", code])
        .output()
        .expect("sisu starts");
    assert_eq!(warm.status.code(), Some(0));
    assert_eq!(cache_entries(&cache).len(), 1);

    let bypassed = sisu_run_cached(&cache, &tmp)
        .env("PATH", "")
        .args(["--no-cache", "-e", code])
        .output()
        .expect("sisu starts");
    let stderr = String::from_utf8_lossy(&bypassed.stderr);
    assert_eq!(bypassed.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("cannot run cc"), "{stderr}");
}

/// GIVEN a clean program, a warning program, and an unwritable `SISU_CACHE_DIR`
/// WHEN `sisu run -v` runs across miss, hit, `--no-cache`, warning, and fallback cases
/// THEN stderr logs the exact cache decision line and stdout holds only program output
#[test]
fn run_verbose_should_log_each_cache_decision() {
    let cache = scratch_path::empty_dir("run_verbose_cache");
    let tmp = scratch_path::empty_dir("run_verbose_tmp");
    let code = "fn main() { print(5) }";

    let miss = sisu_run_cached(&cache, &tmp)
        .args(["-v", "-e", code])
        .output()
        .expect("sisu starts");
    assert_eq!(miss.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&miss.stdout), "5\n");
    assert!(String::from_utf8_lossy(&miss.stderr).contains("sisu: cache: miss, stored "));

    let hit = sisu_run_cached(&cache, &tmp)
        .args(["-v", "-e", code])
        .output()
        .expect("sisu starts");
    assert_eq!(hit.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&hit.stdout), "5\n");
    assert!(String::from_utf8_lossy(&hit.stderr).contains("sisu: cache: hit "));

    let disabled = sisu_run_cached(&cache, &tmp)
        .args(["--no-cache", "-v", "-e", code])
        .output()
        .expect("sisu starts");
    assert_eq!(disabled.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&disabled.stdout), "5\n");
    assert!(
        String::from_utf8_lossy(&disabled.stderr).contains("sisu: cache: disabled (--no-cache)")
    );

    let disabled_warn = sisu_run_cached(&cache, &tmp)
        .args(["--no-cache", "-v", "-e", WARNS])
        .output()
        .expect("sisu starts");
    assert_eq!(disabled_warn.status.code(), Some(0));
    let disabled_warn_err = String::from_utf8_lossy(&disabled_warn.stderr);
    assert!(disabled_warn_err.contains("sisu: cache: disabled (--no-cache)"));
    assert!(!disabled_warn_err.contains("sisu: cache: skipped (build has warnings)"));

    let skipped = sisu_run_cached(&cache, &tmp)
        .args(["-v", "-e", WARNS])
        .output()
        .expect("sisu starts");
    assert_eq!(skipped.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&skipped.stdout), "1\n");
    assert!(
        String::from_utf8_lossy(&skipped.stderr)
            .contains("sisu: cache: skipped (build has warnings)")
    );

    let file_root = scratch_path::empty_dir("run_verbose_file_root");
    let file_cache = file_root.join("not-a-dir");
    fs::write(&file_cache, b"keep").expect("writes file");
    let lookup_fallback = sisu_run_cached(&file_cache, &tmp)
        .args(["-v", "-e", code])
        .output()
        .expect("sisu starts");
    let lookup_err = String::from_utf8_lossy(&lookup_fallback.stderr);
    assert_eq!(lookup_fallback.status.code(), Some(0), "{lookup_err}");
    assert_eq!(String::from_utf8_lossy(&lookup_fallback.stdout), "5\n");
    assert!(
        lookup_err.contains("sisu: cache: fallback (cannot access cache directory "),
        "{lookup_err}"
    );

    let ro_cache = scratch_path::empty_dir("run_verbose_ro_cache");
    let _ro_guard = ModeGuard::restore(ro_cache.clone(), 0o700);
    if make_unwritable(&ro_cache) {
        let fallback = sisu_run_cached(&ro_cache, &tmp)
            .args(["-v", "-e", code])
            .output()
            .expect("sisu starts");
        let stderr = String::from_utf8_lossy(&fallback.stderr);
        assert_eq!(fallback.status.code(), Some(0), "{stderr}");
        assert_eq!(String::from_utf8_lossy(&fallback.stdout), "5\n");
        assert!(stderr.contains("sisu: cache: fallback ("), "{stderr}");
    }
}

/// GIVEN a dangling `run` symlink, a mode `0o500` `run` dir, and a mode `0o300` `run` dir
/// WHEN `sisu run -v` runs a clean program against each cache path
/// THEN each run exits 0, prints program output, and logs the expected fallback or eviction line
#[test]
fn run_verbose_should_log_dir_and_eviction_fallbacks() {
    let tmp = scratch_path::empty_dir("run_verbose_dir_fallbacks_tmp");
    let code = "fn main() { print(5) }";

    let dangling_cache = scratch_path::empty_dir("run_verbose_dangling_cache");
    std::os::unix::fs::symlink(
        dangling_cache.join("missing-target"),
        dangling_cache.join("run"),
    )
    .expect("creates dangling symlink");
    let dangling = sisu_run_cached(&dangling_cache, &tmp)
        .args(["-v", "-e", code])
        .output()
        .expect("sisu starts");
    let dangling_err = String::from_utf8_lossy(&dangling.stderr);
    assert_eq!(dangling.status.code(), Some(0), "{dangling_err}");
    assert_eq!(String::from_utf8_lossy(&dangling.stdout), "5\n");
    assert!(
        dangling_err.contains("sisu: cache: fallback (cannot access cache directory "),
        "{dangling_err}"
    );

    let ro_run_cache = scratch_path::empty_dir("run_verbose_0500_cache");
    let ro_run_dir = ro_run_cache.join("run");
    fs::create_dir(&ro_run_dir).expect("creates run dir");
    let ro_guard = ModeGuard::set(ro_run_dir.clone(), 0o500, 0o700);
    let probe_500 = ro_run_dir.join("probe");
    if fs::write(&probe_500, "").is_ok() {
        fs::remove_file(&probe_500).expect("removes probe");
    } else {
        let fallback_500 = sisu_run_cached(&ro_run_cache, &tmp)
            .args(["-v", "-e", code])
            .output()
            .expect("sisu starts");
        drop(ro_guard);
        let err_500 = String::from_utf8_lossy(&fallback_500.stderr);
        assert_eq!(fallback_500.status.code(), Some(0), "{err_500}");
        assert_eq!(String::from_utf8_lossy(&fallback_500.stdout), "5\n");
        assert!(
            err_500.contains("sisu: cache: fallback (cannot create "),
            "{err_500}"
        );
    }

    let wo_run_cache = scratch_path::empty_dir("run_verbose_0300_cache");
    let wo_run_dir = wo_run_cache.join("run");
    fs::create_dir(&wo_run_dir).expect("creates run dir");
    let wo_guard = ModeGuard::set(wo_run_dir.clone(), 0o300, 0o700);
    if fs::read_dir(&wo_run_dir).is_err() {
        let evict_fail = sisu_run_cached(&wo_run_cache, &tmp)
            .args(["-v", "-e", code])
            .output()
            .expect("sisu starts");
        drop(wo_guard);
        let evict_err = String::from_utf8_lossy(&evict_fail.stderr);
        assert_eq!(evict_fail.status.code(), Some(0), "{evict_err}");
        assert_eq!(String::from_utf8_lossy(&evict_fail.stdout), "5\n");
        assert!(
            evict_err.contains("sisu: cache: eviction failed ("),
            "{evict_err}"
        );
    }
}

/// GIVEN stderr redirected to `/dev/full`
/// WHEN `sisu run -v` runs on a miss and on a warm hit
/// THEN both exit 1 with empty stdout and leave zero `.tmp-sisu-*` directories
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "/dev/full is Linux only")]
fn run_verbose_should_exit_1_and_not_start_when_stderr_is_full() {
    let tmp = scratch_path::empty_dir("run_verbose_full_tmp");
    let code = "fn main() { print(1) }";

    let miss_cache = scratch_path::empty_dir("run_verbose_full_miss_cache");
    let full = fs::File::options()
        .write(true)
        .open("/dev/full")
        .expect("opens /dev/full");
    let miss = sisu_run_cached(&miss_cache, &tmp)
        .args(["-v", "-e", code])
        .stderr(Stdio::from(full))
        .output()
        .expect("sisu starts");
    assert_eq!(miss.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&miss.stdout), "");
    assert_no_staging_dirs(&miss_cache);

    let hit_cache = scratch_path::empty_dir("run_verbose_full_hit_cache");
    let warm = sisu_run_cached(&hit_cache, &tmp)
        .args(["-e", code])
        .output()
        .expect("sisu starts");
    assert_eq!(warm.status.code(), Some(0));
    let full = fs::File::options()
        .write(true)
        .open("/dev/full")
        .expect("opens /dev/full");
    let hit = sisu_run_cached(&hit_cache, &tmp)
        .args(["-v", "-e", code])
        .stderr(Stdio::from(full))
        .output()
        .expect("sisu starts");
    assert_eq!(hit.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&hit.stdout), "");
    assert_no_staging_dirs(&hit_cache);
}

/// GIVEN a fake `cc` that creates a directory at the cache key path before linking
/// WHEN `sisu run -v` runs on a clean program
/// THEN it exits 0, prints the output, logs the install fallback, and leaves no staging dirs
#[test]
fn run_cache_should_fall_back_and_clean_when_install_fails() {
    let cache = scratch_path::empty_dir("run_cache_install_fail_cache");
    let tmp = scratch_path::empty_dir("run_cache_install_fail_tmp");
    let code = "fn main() { print(\"staged-ok\") }";

    let warm = sisu_run_cached(&cache, &tmp)
        .args(["-e", code])
        .output()
        .expect("sisu starts");
    assert_eq!(warm.status.code(), Some(0));
    let key = cache_entries(&cache)
        .into_iter()
        .next()
        .expect("warm run writes cache entry");
    let target = cache.join("run").join(&key);
    fs::remove_file(&target).expect("removes cached file");

    let path = custom_cc(
        "run_cache_install_fail_cc",
        "mkdir -p \"$FAKE_BLOCK_PATH\"\nexec \"$REAL_CC\" \"$@\"",
    );
    let out = sisu_run_cached(&cache, &tmp)
        .env("PATH", &path)
        .env("FAKE_BLOCK_PATH", &target)
        .args(["-v", "-e", code])
        .output()
        .expect("sisu starts");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert_eq!(String::from_utf8_lossy(&out.stdout), "staged-ok\n");
    assert!(
        stderr.contains("sisu: cache: fallback (cannot install cached executable:"),
        "{stderr}"
    );
    assert_no_staging_dirs(&cache);
    assert_empty(&tmp);
    fs::remove_dir(&target).expect("removes blocking directory");

    let quiet = sisu_run_cached(&cache, &tmp)
        .env("PATH", &path)
        .env("FAKE_BLOCK_PATH", &target)
        .args(["-e", code])
        .output()
        .expect("sisu starts");
    let quiet_err = String::from_utf8_lossy(&quiet.stderr);
    assert_eq!(quiet.status.code(), Some(0), "{quiet_err}");
    assert_eq!(String::from_utf8_lossy(&quiet.stdout), "staged-ok\n");
    assert_eq!(quiet_err, "");
    assert_no_staging_dirs(&cache);
    assert_empty(&tmp);
    fs::remove_dir(&target).expect("removes blocking directory");

    let state_dir = scratch_path::empty_dir("run_cache_install_spawn_fail_state");
    let state = state_dir.join("called");
    let spawn_fail_cc = custom_cc(
        "run_cache_install_spawn_fail_cc",
        "if [ \"$1\" = \"--version\" ]; then exec \"$REAL_CC\" \"$@\"; fi\n\
         out=''\n\
         prev=''\n\
         for arg in \"$@\"; do\n\
           if [ \"$prev\" = \"-o\" ]; then out=$arg; fi\n\
           prev=$arg\n\
         done\n\
         if [ ! -f \"$FAKE_STATE\" ]; then\n\
           : > \"$FAKE_STATE\"\n\
           mkdir -p \"$FAKE_BLOCK_PATH\"\n\
           printf '#!/nonexistent/sisu-missing-interp\\n' > \"$out\"\n\
           chmod 700 \"$out\"\n\
           exit 0\n\
         fi\n\
         exec \"$REAL_CC\" \"$@\"",
    );
    let both = sisu_run_cached(&cache, &tmp)
        .env("PATH", &spawn_fail_cc)
        .env("FAKE_BLOCK_PATH", &target)
        .env("FAKE_STATE", &state)
        .args(["-v", "-e", code])
        .output()
        .expect("sisu starts");
    let both_err = String::from_utf8_lossy(&both.stderr);
    assert_eq!(both.status.code(), Some(0), "{both_err}");
    assert_eq!(String::from_utf8_lossy(&both.stdout), "staged-ok\n");
    assert!(
        both_err.contains("sisu: cache: fallback (cannot install cached executable:"),
        "{both_err}"
    );
    assert!(
        both_err.contains("sisu: cache: fallback (cannot run "),
        "{both_err}"
    );
    assert_no_staging_dirs(&cache);
    assert_empty(&tmp);
    fs::remove_dir(&target).expect("removes blocking directory");
}

/// GIVEN a fake `cc` that succeeds without writing the staged output executable
/// WHEN `sisu run` runs on a clean program
/// THEN it exits 1, reports `cannot run`, and leaves zero staging dirs and an empty `TMPDIR`
#[test]
fn run_cache_should_report_missing_linker_output_and_clean_staging() {
    let cache = scratch_path::empty_dir("run_cache_no_output_cache");
    let tmp = scratch_path::empty_dir("run_cache_no_output_tmp");
    let path = fake_cc("run_cache_no_output_cc");

    let out = sisu_run_cached(&cache, &tmp)
        .env("PATH", &path)
        .env("FAKE_CC", "no-output")
        .args(["-e", "fn main() { print(1) }"])
        .output()
        .expect("sisu starts");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("cannot run "), "{stderr}");
    assert_no_staging_dirs(&cache);
    assert_empty(&tmp);
}

/// GIVEN a fake `cc` that writes an unrunnable script on call 1 and links normally on call 2
/// WHEN `sisu run` runs on a clean program
/// THEN it falls back to `TMPDIR`, exits 0, prints the output, and leaves no staging dirs
#[test]
fn run_cache_should_fall_back_when_installed_miss_fails_spawn() {
    let cache = scratch_path::empty_dir("run_cache_miss_spawn_cache");
    let tmp = scratch_path::empty_dir("run_cache_miss_spawn_tmp");
    let state_dir = scratch_path::empty_dir("run_cache_miss_spawn_state");
    let state = state_dir.join("called");
    let path = custom_cc(
        "run_cache_miss_spawn_cc",
        "if [ \"$1\" = \"--version\" ]; then exec \"$REAL_CC\" \"$@\"; fi\n\
         out=''\n\
         prev=''\n\
         for arg in \"$@\"; do\n\
           if [ \"$prev\" = \"-o\" ]; then out=$arg; fi\n\
           prev=$arg\n\
         done\n\
         if [ ! -f \"$FAKE_STATE\" ]; then\n\
           : > \"$FAKE_STATE\"\n\
           printf '#!/nonexistent/x\\n' > \"$out\"\n\
           chmod 700 \"$out\"\n\
           exit 0\n\
         fi\n\
         exec \"$REAL_CC\" \"$@\"",
    );
    let out = sisu_run_cached(&cache, &tmp)
        .env("PATH", &path)
        .env("FAKE_STATE", &state)
        .args(["-e", "fn main() { print(\"fallback-ok\") }"])
        .output()
        .expect("sisu starts");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert_eq!(String::from_utf8_lossy(&out.stdout), "fallback-ok\n");
    assert_no_staging_dirs(&cache);
    assert!(state.is_file(), "fake cc should have run at least once");
    assert_empty(&tmp);
}

/// Checks whether setting `dir` to mode `0o600` blocks lookups. Returns `false` when the user can
/// still traverse it, as root can.
fn make_unsearchable(dir: &Path) -> bool {
    use std::io::ErrorKind;
    use std::os::unix::fs::PermissionsExt;

    let marker = dir.join("probe");
    fs::write(&marker, b"").expect("writes probe file");
    fs::set_permissions(dir, fs::Permissions::from_mode(0o600)).expect("locks directory");
    let blocked =
        fs::symlink_metadata(&marker).is_err_and(|e| e.kind() == ErrorKind::PermissionDenied);
    if !blocked {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).expect("unlocks directory");
        fs::remove_file(&marker).expect("removes probe file");
    }
    blocked
}

/// GIVEN a clean program and an unusable or untrusted cache directory
/// WHEN `sisu run` runs without `-v`
/// THEN it exits 0, prints stdout, prints no stderr, and leaves `TMPDIR` empty
#[test]
fn run_should_fall_back_silently_for_unusable_cache_dir() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = scratch_path::empty_dir("run_unusable_cache_dir_tmp");
    let code = "fn main() { print(\"dir-ok\") }";

    let assert_ok = |label: &str, out: Output| {
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(0), "{label}: {stderr}");
        assert_eq!(String::from_utf8_lossy(&out.stdout), "dir-ok\n", "{label}");
        assert_eq!(stderr, "", "{label}");
        assert_empty(&tmp);
    };

    // Row 1: all cache env vars unset.
    let unset = sisu_run_cached(&tmp, &tmp)
        .env_remove("SISU_CACHE_DIR")
        .env_remove("XDG_CACHE_HOME")
        .env_remove("HOME")
        .args(["-e", code])
        .output()
        .expect("sisu starts");
    assert_ok("all env vars unset", unset);

    // Row 2: SISU_CACHE_DIR points to a regular file.
    let file_root = scratch_path::empty_dir("run_unusable_cache_file_root");
    let file_cache = file_root.join("not-a-dir");
    fs::write(&file_cache, b"keep").expect("writes file");
    let file_out = sisu_run_cached(&file_cache, &tmp)
        .args(["-e", code])
        .output()
        .expect("sisu starts");
    assert_ok("cache root is regular file", file_out);
    assert_eq!(fs::read(&file_cache).expect("reads file"), b"keep");

    // Row 3: SISU_CACHE_DIR points to a mode 0o555 directory.
    let ro_cache = scratch_path::empty_dir("run_unusable_cache_ro");
    let ro_guard = ModeGuard::restore(ro_cache.clone(), 0o700);
    if make_unwritable(&ro_cache) {
        let ro_out = sisu_run_cached(&ro_cache, &tmp)
            .args(["-e", code])
            .output()
            .expect("sisu starts");
        drop(ro_guard);
        assert_ok("mode 0o555 dir", ro_out);
    }

    // Row 4: SISU_CACHE_DIR/run has mode 0o600 (unsearchable).
    let unsearchable_cache = scratch_path::empty_dir("run_unusable_cache_0600");
    let unsearchable_run = unsearchable_cache.join("run");
    fs::create_dir(&unsearchable_run).expect("creates run dir");
    let unsearchable_guard = ModeGuard::restore(unsearchable_run.clone(), 0o700);
    if make_unsearchable(&unsearchable_run) {
        let out = sisu_run_cached(&unsearchable_cache, &tmp)
            .args(["-e", code])
            .output()
            .expect("sisu starts");
        drop(unsearchable_guard);
        assert_ok("mode 0o600 run dir", out);
    }

    // Row 5: SISU_CACHE_DIR/run has mode 0o777 (group/world-writable).
    let world_cache = scratch_path::empty_dir("run_unusable_cache_0777");
    let world_run = world_cache.join("run");
    fs::create_dir(&world_run).expect("creates run dir");
    fs::set_permissions(&world_run, fs::Permissions::from_mode(0o777)).expect("sets mode 0o777");
    let world_out = sisu_run_cached(&world_cache, &tmp)
        .args(["-e", code])
        .output()
        .expect("sisu starts");
    assert_eq!(
        fs::metadata(&world_run)
            .expect("reads metadata")
            .permissions()
            .mode()
            & 0o777,
        0o777
    );
    assert_eq!(
        cache_entries(&world_cache),
        Vec::<std::ffi::OsString>::new(),
        "untrusted 0o777 run dir should stay empty"
    );
    assert_ok("mode 0o777 run dir", world_out);
}

/// GIVEN a clean program and an untrusted entry at its cache key
/// WHEN `sisu run` runs without `-v`
/// THEN it exits 0, prints stdout, prints no stderr, and leaves `TMPDIR` empty
/// AND the pre-existing entry at `<key>` stays untouched
#[test]
fn run_should_fall_back_silently_for_untrusted_cache_entry() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = scratch_path::empty_dir("run_untrusted_entry_tmp");
    let code = "fn main() { print(\"entry-ok\") }";

    // Warm once in a scratch dir to learn the cache key name.
    let key_cache = scratch_path::empty_dir("run_untrusted_entry_key");
    let warm = sisu_run_cached(&key_cache, &tmp)
        .args(["-e", code])
        .output()
        .expect("sisu starts");
    assert_eq!(warm.status.code(), Some(0));
    let key = cache_entries(&key_cache)
        .into_iter()
        .next()
        .expect("warm run stores cache entry");

    let run_case = |label: &str, setup: &dyn Fn(&Path)| -> PathBuf {
        let cache = scratch_path::empty_dir(&format!("run_untrusted_entry_{label}"));
        let run_dir = cache.join("run");
        fs::create_dir(&run_dir).expect("creates run dir");
        fs::set_permissions(&run_dir, fs::Permissions::from_mode(0o700)).expect("sets run mode");
        let entry = run_dir.join(&key);
        setup(&entry);

        let out = sisu_run_cached(&cache, &tmp)
            .args(["-e", code])
            .output()
            .expect("sisu starts");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(0), "{label}: {stderr}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "entry-ok\n",
            "{label}"
        );
        assert_eq!(stderr, "", "{label}");
        assert_empty(&tmp);
        entry
    };

    // Row 1: symlink at <key> pointing to an executable script.
    let target_dir = scratch_path::empty_dir("run_untrusted_entry_symlink_target");
    let target = target_dir.join("target");
    fs::write(&target, b"#!/bin/sh\necho UNTRUSTED\n").expect("writes symlink target");
    fs::set_permissions(&target, fs::Permissions::from_mode(0o700)).expect("sets target mode");
    let sym = run_case("symlink", &|entry| {
        std::os::unix::fs::symlink(&target, entry).expect("creates symlink");
    });
    assert!(
        fs::symlink_metadata(&sym)
            .expect("stats symlink")
            .file_type()
            .is_symlink()
    );
    assert_eq!(fs::read_link(&sym).expect("reads symlink"), target);

    // Row 2: directory at <key>.
    let dir_entry = run_case("dir", &|entry| {
        fs::create_dir(entry).expect("creates dir");
        fs::write(entry.join("marker"), b"keep").expect("writes marker");
    });
    assert!(dir_entry.is_dir());
    assert_eq!(
        fs::read(dir_entry.join("marker")).expect("reads marker"),
        b"keep"
    );

    // Row 3: empty 0-byte mode 0o700 file at <key>.
    let empty_entry = run_case("empty", &|entry| {
        fs::write(entry, b"").expect("writes empty file");
        fs::set_permissions(entry, fs::Permissions::from_mode(0o700)).expect("sets mode 0o700");
    });
    assert_eq!(fs::symlink_metadata(&empty_entry).expect("stats").len(), 0);

    // Row 4: mode 0o600 non-executable file at <key>.
    let mode_0600 = run_case("mode_0600", &|entry| {
        fs::write(entry, b"keep-0600").expect("writes file");
        fs::set_permissions(entry, fs::Permissions::from_mode(0o600)).expect("sets mode 0o600");
    });
    assert_eq!(
        fs::symlink_metadata(&mode_0600)
            .expect("stats")
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert_eq!(fs::read(&mode_0600).expect("reads"), b"keep-0600");

    // Row 5: mode 0o777 writable executable script at <key>.
    let payload_0777 = b"#!/bin/sh\necho UNTRUSTED\n";
    let mode_0777 = run_case("mode_0777", &|entry| {
        fs::write(entry, payload_0777).expect("writes file");
        fs::set_permissions(entry, fs::Permissions::from_mode(0o777)).expect("sets mode 0o777");
    });
    assert_eq!(
        fs::symlink_metadata(&mode_0777)
            .expect("stats")
            .permissions()
            .mode()
            & 0o777,
        0o777
    );
    assert_eq!(fs::read(&mode_0777).expect("reads"), payload_0777);
}

/// GIVEN a mode `0o700` cache entry whose bytes fail to execute on `spawn`
/// WHEN `sisu run` runs in text mode, `-v` mode, and `--format json` mode
/// THEN it falls back to `TMPDIR`, exits 0, logs the fallback with `-v`, and emits one JSON summary
#[test]
fn run_should_fall_back_on_any_cached_spawn_error() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = scratch_path::empty_dir("run_spawn_err_tmp");
    let code = "fn main() { print(\"spawn-ok\") }";
    let key_cache = scratch_path::empty_dir("run_spawn_err_key");
    let warm = sisu_run_cached(&key_cache, &tmp)
        .args(["-e", code])
        .output()
        .expect("sisu starts");
    assert_eq!(warm.status.code(), Some(0));
    let key = cache_entries(&key_cache)
        .into_iter()
        .next()
        .expect("warm run writes entry");

    let interp_dir = scratch_path::empty_dir("run_spawn_err_interp");
    let bad_interp = interp_dir.join("noexec-interp");
    fs::write(&bad_interp, b"#!/bin/sh\n").expect("writes interp file");
    fs::set_permissions(&bad_interp, fs::Permissions::from_mode(0o600)).expect("sets mode 0o600");
    let eacces_payload = format!("#!{}\n", bad_interp.display());

    let mut payloads: Vec<(&str, Vec<u8>)> = vec![
        ("enoent", b"#!/nonexistent/sisu-missing-interp\n".to_vec()),
        ("eacces", eacces_payload.into_bytes()),
    ];
    if cfg!(target_os = "linux") {
        payloads.push(("enoexec", vec![0u8; 4096]));
    }

    for (label, bytes) in &payloads {
        let cache = scratch_path::empty_dir(&format!("run_spawn_err_{label}"));
        let run_dir = cache.join("run");
        fs::create_dir(&run_dir).expect("creates run dir");
        fs::set_permissions(&run_dir, fs::Permissions::from_mode(0o700)).expect("sets run mode");
        let entry = run_dir.join(&key);
        fs::write(&entry, bytes).expect("writes payload");
        fs::set_permissions(&entry, fs::Permissions::from_mode(0o700)).expect("sets entry mode");

        let text = sisu_run_cached(&cache, &tmp)
            .args(["-e", code])
            .output()
            .expect("sisu starts");
        let text_err = String::from_utf8_lossy(&text.stderr);
        assert_eq!(text.status.code(), Some(0), "{label} text: {text_err}");
        assert_eq!(
            String::from_utf8_lossy(&text.stdout),
            "spawn-ok\n",
            "{label}"
        );
        assert_eq!(text_err, "", "{label} text");
        assert_empty(&tmp);

        if *label == "enoent" {
            let verbose = sisu_run_cached(&cache, &tmp)
                .args(["-v", "-e", code])
                .output()
                .expect("sisu starts");
            let verbose_err = String::from_utf8_lossy(&verbose.stderr);
            assert_eq!(
                verbose.status.code(),
                Some(0),
                "{label} verbose: {verbose_err}"
            );
            assert_eq!(
                String::from_utf8_lossy(&verbose.stdout),
                "spawn-ok\n",
                "{label}"
            );
            assert!(
                verbose_err.contains("sisu: cache: fallback (cannot run "),
                "{label} verbose: {verbose_err}"
            );
            assert_empty(&tmp);
        }

        let json = sisu_run_cached(&cache, &tmp)
            .args(["--format", "json", "-e", code])
            .output()
            .expect("sisu starts");
        let json_err = String::from_utf8_lossy(&json.stderr);
        assert_eq!(json.status.code(), Some(0), "{label} json: {json_err}");
        assert_eq!(
            String::from_utf8_lossy(&json.stdout),
            "spawn-ok\n",
            "{label}"
        );
        let summaries = json_err
            .lines()
            .filter(|line| {
                serde_json::from_str::<serde_json::Value>(line)
                    .is_ok_and(|value| value["kind"] == "summary")
            })
            .count();
        assert_eq!(summaries, 1, "{label} json: {json_err}");
        assert_empty(&tmp);
    }
}

/// GIVEN a mode `0o700` cache entry that fails to execute on `spawn` and an empty `PATH`
/// WHEN `sisu run` runs in text mode and in `--format json` mode
/// THEN it exits 1, reports `cannot run cc`, and emits one JSON summary
#[test]
fn run_should_report_missing_cc_after_cached_spawn_error() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = scratch_path::empty_dir("run_spawn_err_no_cc_tmp");
    let code = "fn main() { print(\"spawn-ok\") }";
    let key_cache = scratch_path::empty_dir("run_spawn_err_no_cc_key");
    let warm = sisu_run_cached(&key_cache, &tmp)
        .args(["-e", code])
        .output()
        .expect("sisu starts");
    assert_eq!(warm.status.code(), Some(0));
    let key = cache_entries(&key_cache)
        .into_iter()
        .next()
        .expect("warm run writes entry");

    let no_cc_cache = scratch_path::empty_dir("run_spawn_err_no_cc");
    let no_cc_run = no_cc_cache.join("run");
    fs::create_dir(&no_cc_run).expect("creates run dir");
    fs::set_permissions(&no_cc_run, fs::Permissions::from_mode(0o700)).expect("sets run mode");
    let no_cc_entry = no_cc_run.join(&key);
    fs::write(&no_cc_entry, b"#!/nonexistent/sisu-missing-interp\n").expect("writes payload");
    fs::set_permissions(&no_cc_entry, fs::Permissions::from_mode(0o700)).expect("sets entry mode");

    let text_fail = sisu_run_cached(&no_cc_cache, &tmp)
        .env("PATH", "")
        .args(["-e", code])
        .output()
        .expect("sisu starts");
    let text_fail_err = String::from_utf8_lossy(&text_fail.stderr);
    assert_eq!(text_fail.status.code(), Some(1), "{text_fail_err}");
    assert!(text_fail_err.contains("cannot run cc"), "{text_fail_err}");
    assert_empty(&tmp);

    let json_fail = sisu_run_cached(&no_cc_cache, &tmp)
        .env("PATH", "")
        .args(["--format", "json", "-e", code])
        .output()
        .expect("sisu starts");
    let json_fail_err = String::from_utf8_lossy(&json_fail.stderr);
    assert_eq!(json_fail.status.code(), Some(1), "{json_fail_err}");
    let mut summary_count = 0usize;
    let mut tool_error_found = false;
    for line in json_fail_err.lines() {
        let value: serde_json::Value = serde_json::from_str(line).expect("stderr line is JSON");
        if value["kind"] == "summary" {
            summary_count += 1;
        }
        if value["kind"] == "tool_error"
            && value["message"]
                .as_str()
                .is_some_and(|msg| msg.contains("cannot run cc"))
        {
            tool_error_found = true;
        }
    }
    assert_eq!(summary_count, 1, "{json_fail_err}");
    assert!(tool_error_found, "{json_fail_err}");
    assert_empty(&tmp);
}

/// GIVEN a fake `cc` that writes a broken shebang on call 1 and fails or repeats on call 2
/// WHEN `sisu run` falls back in text mode and in `--format json` mode
/// THEN it exits 1, reports the error after one JSON summary, and leaves `TMPDIR` empty
#[test]
fn run_should_report_fallback_compile_and_spawn_failures() {
    let tmp = scratch_path::empty_dir("run_fallback_fail_tmp");
    let state_dir = scratch_path::empty_dir("run_fallback_fail_state");
    let state = state_dir.join("called");
    let code = "fn main() { print(\"unreachable\") }";

    let fail_second_cc = custom_cc(
        "run_fallback_fail_second_cc",
        "if [ \"$1\" = \"--version\" ]; then exec \"$REAL_CC\" \"$@\"; fi\n\
         out=''\n\
         prev=''\n\
         for arg in \"$@\"; do\n\
           if [ \"$prev\" = \"-o\" ]; then out=$arg; fi\n\
           prev=$arg\n\
         done\n\
         if [ ! -f \"$FAKE_STATE\" ]; then\n\
           : > \"$FAKE_STATE\"\n\
           printf '#!/nonexistent/x\\n' > \"$out\"\n\
           chmod 700 \"$out\"\n\
           exit 0\n\
         fi\n\
         exit 1",
    );

    let text_cache = scratch_path::empty_dir("run_fallback_fail_second_text_cache");
    let text_out = sisu_run_cached(&text_cache, &tmp)
        .env("PATH", &fail_second_cc)
        .env("FAKE_STATE", &state)
        .args(["-e", code])
        .output()
        .expect("sisu starts");
    let text_err = String::from_utf8_lossy(&text_out.stderr);
    assert_eq!(text_out.status.code(), Some(1), "{text_err}");
    assert!(text_err.contains("cc failed"), "{text_err}");
    assert_empty(&tmp);

    fs::remove_file(&state).expect("resets fake cc state");
    let json_cache = scratch_path::empty_dir("run_fallback_fail_second_json_cache");
    let json_out = sisu_run_cached(&json_cache, &tmp)
        .env("PATH", &fail_second_cc)
        .env("FAKE_STATE", &state)
        .args(["--format", "json", "-e", code])
        .output()
        .expect("sisu starts");
    let json_err = String::from_utf8_lossy(&json_out.stderr);
    assert_eq!(json_out.status.code(), Some(1), "{json_err}");
    let mut summary_index = None;
    let mut summary_count = 0usize;
    let mut tool_error_after_summary_found = false;
    for (idx, line) in json_err.lines().enumerate() {
        let value: serde_json::Value = serde_json::from_str(line).expect("stderr line is JSON");
        if value["kind"] == "summary" {
            summary_count += 1;
            summary_index = Some(idx);
        }
        if value["kind"] == "tool_error"
            && value["message"]
                .as_str()
                .is_some_and(|msg| msg.contains("cc failed"))
            && summary_index.is_some_and(|s| idx > s)
        {
            tool_error_after_summary_found = true;
        }
    }
    assert_eq!(summary_count, 1, "{json_err}");
    assert!(tool_error_after_summary_found, "{json_err}");
    assert_empty(&tmp);

    let always_bad_cc = custom_cc(
        "run_fallback_always_bad_cc",
        "if [ \"$1\" = \"--version\" ]; then exec \"$REAL_CC\" \"$@\"; fi\n\
         out=''\n\
         prev=''\n\
         for arg in \"$@\"; do\n\
           if [ \"$prev\" = \"-o\" ]; then out=$arg; fi\n\
           prev=$arg\n\
         done\n\
         printf '#!/nonexistent/x\\n' > \"$out\"\n\
         chmod 700 \"$out\"",
    );
    let spawn_cache = scratch_path::empty_dir("run_fallback_always_bad_cache");
    let spawn_out = sisu_run_cached(&spawn_cache, &tmp)
        .env("PATH", &always_bad_cc)
        .args(["-e", code])
        .output()
        .expect("sisu starts");
    let spawn_err = String::from_utf8_lossy(&spawn_out.stderr);
    assert_eq!(spawn_out.status.code(), Some(1), "{spawn_err}");
    assert!(spawn_err.contains("cannot run"), "{spawn_err}");
    assert_empty(&tmp);
}

/// GIVEN cached entries A, B, and C with strictly increasing mtimes and unrelated files
/// WHEN A is hit, D is written with a tight cap, and E is written with an invalid cap
/// THEN B is evicted while A, C, D, and unrelated files stay
/// AND invalid `SISU_CACHE_MAX_SIZE` warns only on cache writes, never on hits
#[test]
fn run_cache_should_evict_lru_entries_and_preserve_non_cache_files() {
    use std::collections::BTreeSet;
    use std::time::{Duration, SystemTime};

    let cache = scratch_path::empty_dir("run_cache_lru_cache");
    let tmp = scratch_path::empty_dir("run_cache_lru_tmp");
    let run_dir = cache.join("run");

    let build_one = |target_cache: &Path, code: &str, max_size: &str, verbose: bool| {
        let before: BTreeSet<_> = cache_entries(target_cache).into_iter().collect();
        let mut cmd = sisu_run_cached(target_cache, &tmp);
        cmd.env("SISU_CACHE_MAX_SIZE", max_size);
        if verbose {
            cmd.arg("-v");
        }
        let out = cmd.args(["-e", code]).output().expect("sisu starts");
        let after: BTreeSet<_> = cache_entries(target_cache).into_iter().collect();
        let added: Vec<_> = after.difference(&before).cloned().collect();
        (out, added)
    };

    let code_a = "fn main() { print(\"A\") }";
    let code_b = "fn main() { print(\"B\") }";
    let code_c = "fn main() { print(\"C\") }";
    let code_d = "fn main() { print(\"D\") }";
    let code_e = "fn main() { print(\"E\") }";

    let (out_a, added_a) = build_one(&cache, code_a, "unlimited", false);
    assert_eq!(out_a.status.code(), Some(0));
    let entry_a = added_a.into_iter().next().expect("entry A stored");

    let (out_b, added_b) = build_one(&cache, code_b, "unlimited", false);
    assert_eq!(out_b.status.code(), Some(0));
    let entry_b = added_b.into_iter().next().expect("entry B stored");

    let (out_c, added_c) = build_one(&cache, code_c, "unlimited", false);
    assert_eq!(out_c.status.code(), Some(0));
    let entry_c = added_c.into_iter().next().expect("entry C stored");

    let path_a = run_dir.join(&entry_a);
    let path_b = run_dir.join(&entry_b);
    let path_c = run_dir.join(&entry_c);

    let now = SystemTime::now();
    let set_mtime = |path: &Path, age_secs: u64| {
        let file = fs::File::options()
            .write(true)
            .open(path)
            .expect("opens cached entry");
        file.set_modified(now - Duration::from_secs(age_secs))
            .expect("sets entry mtime");
    };
    set_mtime(&path_a, 30);
    set_mtime(&path_b, 20);
    set_mtime(&path_c, 10);

    let notes = run_dir.join("notes.txt");
    let tmp_notes = run_dir.join(".tmp-notes");
    fs::write(&notes, b"keep-notes").expect("writes notes.txt");
    fs::write(&tmp_notes, b"keep-tmp-notes").expect("writes .tmp-notes");

    // Cache hit ignores invalid SISU_CACHE_MAX_SIZE and refreshes A's mtime.
    let hit_a = sisu_run_cached(&cache, &tmp)
        .env("SISU_CACHE_MAX_SIZE", "bogus")
        .args(["-v", "-e", code_a])
        .output()
        .expect("sisu starts");
    let hit_err = String::from_utf8_lossy(&hit_a.stderr);
    assert_eq!(hit_a.status.code(), Some(0), "{hit_err}");
    assert_eq!(String::from_utf8_lossy(&hit_a.stdout), "A\n");
    assert!(hit_err.contains("sisu: cache: hit "), "{hit_err}");
    assert!(
        !hit_err.contains("invalid SISU_CACHE_MAX_SIZE"),
        "{hit_err}"
    );

    // Measure D in a scratch cache so the cap matches size(A) + size(C) + size(D).
    let measure_cache = scratch_path::empty_dir("run_cache_lru_measure");
    let (measure_out, added_measure) = build_one(&measure_cache, code_d, "unlimited", false);
    assert_eq!(measure_out.status.code(), Some(0));
    let entry_measure = added_measure.into_iter().next().expect("measured D stored");
    let size_a = fs::metadata(&path_a).expect("stats A").len();
    let size_c = fs::metadata(&path_c).expect("stats C").len();
    let size_d = fs::metadata(measure_cache.join("run").join(&entry_measure))
        .expect("stats D")
        .len();
    let cap = size_a + size_c + size_d;

    let (out_d, added_d) = build_one(&cache, code_d, &cap.to_string(), true);
    let err_d = String::from_utf8_lossy(&out_d.stderr);
    assert_eq!(out_d.status.code(), Some(0), "{err_d}");
    assert_eq!(String::from_utf8_lossy(&out_d.stdout), "D\n");
    assert!(err_d.contains("sisu: cache: evicted 1 entry ("), "{err_d}");
    let entry_d = added_d.into_iter().next().expect("entry D stored");
    let path_d = run_dir.join(&entry_d);

    assert!(!path_b.exists(), "oldest entry B should be evicted");
    assert!(path_a.exists(), "refreshed entry A should remain");
    assert!(path_c.exists(), "newer entry C should remain");
    assert!(path_d.exists(), "new entry D should remain");
    assert!(notes.exists(), "notes.txt should remain");
    assert!(tmp_notes.exists(), ".tmp-notes should remain");

    // Cache miss logs the invalid SISU_CACHE_MAX_SIZE warning.
    let (out_e, _) = build_one(&cache, code_e, "bogus", true);
    let err_e = String::from_utf8_lossy(&out_e.stderr);
    assert_eq!(out_e.status.code(), Some(0), "{err_e}");
    assert_eq!(String::from_utf8_lossy(&out_e.stdout), "E\n");
    assert!(
        err_e.contains("sisu: cache: invalid SISU_CACHE_MAX_SIZE (bogus); using default 1 GiB"),
        "{err_e}"
    );
}

/// GIVEN existing cached entries A and B in `SISU_CACHE_DIR`
/// WHEN a distinct program C runs with `SISU_CACHE_MAX_SIZE=0` and `-v`
/// THEN entries A and B are evicted, entry C stays, and stderr reports `2 entries`
#[test]
fn run_cache_should_keep_installed_entry_when_larger_than_cap() {
    let cache = scratch_path::empty_dir("run_cache_keep_installed_cache");
    let tmp = scratch_path::empty_dir("run_cache_keep_installed_tmp");

    let first = sisu_run_cached(&cache, &tmp)
        .args(["-e", "fn main() { print(\"A\") }"])
        .output()
        .expect("sisu starts");
    assert_eq!(first.status.code(), Some(0));
    let entry_a = cache_entries(&cache)
        .into_iter()
        .next()
        .expect("entry A stored");

    let second = sisu_run_cached(&cache, &tmp)
        .args(["-e", "fn main() { print(\"B\") }"])
        .output()
        .expect("sisu starts");
    assert_eq!(second.status.code(), Some(0));
    let entry_b = cache_entries(&cache)
        .into_iter()
        .find(|entry| entry != &entry_a)
        .expect("entry B stored");

    let third = sisu_run_cached(&cache, &tmp)
        .env("SISU_CACHE_MAX_SIZE", "0")
        .args(["-v", "-e", "fn main() { print(\"C\") }"])
        .output()
        .expect("sisu starts");
    let stderr = String::from_utf8_lossy(&third.stderr);
    assert_eq!(third.status.code(), Some(0), "{stderr}");
    assert_eq!(String::from_utf8_lossy(&third.stdout), "C\n");
    assert!(
        stderr.contains("sisu: cache: evicted 2 entries ("),
        "{stderr}"
    );

    let entries = cache_entries(&cache);
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert_ne!(entries[0], entry_a, "entry A should be evicted");
    assert_ne!(entries[0], entry_b, "entry B should be evicted");
}

/// GIVEN four parallel `sisu run` processes sharing one `SISU_CACHE_DIR`
/// WHEN they run cold with `-v` and then warm without `-v`
/// THEN all eight exit 0 with expected output and zero fallback lines
/// AND the cache holds one executable and zero `.tmp-sisu-*` directories
#[test]
fn run_cache_should_handle_concurrent_cold_and_warm_runs() {
    let cache = scratch_path::empty_dir("run_cache_concurrent_cache");
    let tmp = scratch_path::empty_dir("run_cache_concurrent_tmp");
    let code = "fn main() { print(\"race-ok\") }";

    let cold: Vec<_> = (0..4)
        .map(|_| {
            sisu_run_cached(&cache, &tmp)
                .args(["-v", "-e", code])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("sisu starts")
        })
        .collect();
    for (idx, child) in cold.into_iter().enumerate() {
        let out = child.wait_with_output().expect("sisu exits");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(0), "cold {idx}: {stderr}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "race-ok\n",
            "cold {idx}"
        );
        assert!(
            !stderr.contains("sisu: cache: fallback"),
            "cold {idx}: {stderr}"
        );
    }

    let warm: Vec<_> = (0..4)
        .map(|_| {
            sisu_run_cached(&cache, &tmp)
                .args(["-e", code])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("sisu starts")
        })
        .collect();
    for (idx, child) in warm.into_iter().enumerate() {
        let out = child.wait_with_output().expect("sisu exits");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(0), "warm {idx}: {stderr}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "race-ok\n",
            "warm {idx}"
        );
        assert_eq!(stderr, "", "warm {idx}");
    }

    assert_eq!(cache_entries(&cache).len(), 1);
    assert_no_staging_dirs(&cache);
}

/// GIVEN `umask 0200` and a nested `SISU_CACHE_DIR` that does not exist yet
/// WHEN `sisu run` runs a clean program twice
/// THEN both runs exit 0 and print stdout
/// AND both the `run` directory and cached executable have mode `0o700`
#[test]
fn run_cache_should_create_owner_only_entry_under_restrictive_umask() {
    use std::os::unix::fs::PermissionsExt;

    let root = scratch_path::empty_dir("run_cache_umask_root");
    let cache = root.join("nested").join("cache");
    let tmp = scratch_path::empty_dir("run_cache_umask_tmp");
    let code = "fn main() { print(42) }";

    for run in 0..2 {
        let out = Command::new("sh")
            .args(["-c", "umask 0200; exec \"$@\"", "sh"])
            .arg(env!("CARGO_BIN_EXE_sisu"))
            .args(["run", "-e", code])
            .env("SISU_CACHE_DIR", &cache)
            .env("TMPDIR", &tmp)
            .output()
            .expect("sh starts");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(0), "run {run}: {stderr}");
        assert_eq!(String::from_utf8_lossy(&out.stdout), "42\n", "run {run}");
    }

    let run_dir = cache.join("run");
    let run_mode = fs::metadata(&run_dir)
        .expect("reads run dir metadata")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(run_mode, 0o700);
    let entries = cache_entries(&cache);
    assert_eq!(entries.len(), 1, "{entries:?}");
    let exe_mode = fs::symlink_metadata(run_dir.join(&entries[0]))
        .expect("reads entry metadata")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(exe_mode, 0o700);
}

/// GIVEN a compile error, a missing `cc`, and a failing `cc` wrapper
/// WHEN `sisu run` runs each with an empty `SISU_CACHE_DIR`
/// THEN each exits 1 with the expected error
/// AND the cache holds zero executables and zero `.tmp-sisu-*` directories
#[test]
fn run_cache_should_fail_and_clean_staging_on_compile_or_link_error() {
    let tmp = scratch_path::empty_dir("run_cache_errors_tmp");
    let diagnostics = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/diagnostics"));

    let compile_cache = scratch_path::empty_dir("run_cache_error_compile");
    let compile_out = sisu_run_cached(&compile_cache, &tmp)
        .current_dir(diagnostics)
        .arg("E0001.sisu")
        .output()
        .expect("sisu starts");
    assert_eq!(compile_out.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&compile_out.stdout), "");
    assert_eq!(
        String::from_utf8_lossy(&compile_out.stderr),
        fs::read_to_string(diagnostics.join("E0001.err")).expect("reads E0001.err")
    );
    assert_eq!(
        cache_entries(&compile_cache),
        Vec::<std::ffi::OsString>::new()
    );

    let missing_cc_cache = scratch_path::empty_dir("run_cache_error_no_cc");
    let missing_cc_out = sisu_run_cached(&missing_cc_cache, &tmp)
        .env("PATH", "")
        .args(["-e", "fn main() { print(1) }"])
        .output()
        .expect("sisu starts");
    let missing_cc_err = String::from_utf8_lossy(&missing_cc_out.stderr);
    assert_eq!(missing_cc_out.status.code(), Some(1), "{missing_cc_err}");
    assert!(
        missing_cc_err.starts_with("sisu: cannot run cc: "),
        "{missing_cc_err}"
    );
    assert_eq!(
        cache_entries(&missing_cc_cache),
        Vec::<std::ffi::OsString>::new()
    );

    let fail_cc_cache = scratch_path::empty_dir("run_cache_error_cc_fail");
    let fail_cc_path = custom_cc(
        "run_cache_error_cc_fail_bin",
        "if [ \"$1\" = \"--version\" ]; then exec \"$REAL_CC\" \"$@\"; fi\n\
         echo link-boom >&2\n\
         exit 1",
    );
    let fail_cc_out = sisu_run_cached(&fail_cc_cache, &tmp)
        .env("PATH", &fail_cc_path)
        .args(["-e", "fn main() { print(1) }"])
        .output()
        .expect("sisu starts");
    let fail_cc_err = String::from_utf8_lossy(&fail_cc_out.stderr);
    assert_eq!(fail_cc_out.status.code(), Some(1), "{fail_cc_err}");
    assert!(fail_cc_err.contains("cc failed"), "{fail_cc_err}");
    assert_eq!(
        cache_entries(&fail_cc_cache),
        Vec::<std::ffi::OsString>::new()
    );
    assert_no_staging_dirs(&fail_cc_cache);
}
