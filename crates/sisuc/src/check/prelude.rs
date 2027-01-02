//! The prelude: the functions every file sees without an import, `print`, `eprint`, `panic`,
//! `read_line` and `dbg`. No top-level function, class or constant takes one of their names.
//! `todo`, a keyword that panics as `panic` does, is checked here too.

use std::sync::Arc;

use super::array::pair;
use super::expr::{path, read_jump, typed, unlabeled};
use super::mut_args::Callee;
use super::reports::Reported;
use super::{Checked, Checker, Expectation, Origin, Poisoned, type_of};
use crate::ast;
use crate::diagnostic::{DiagnosticKind, Expected, MismatchFix};
use crate::source::Span;
use crate::symbol::Symbol;
use crate::tir::{self, Stream, Type, TypeKind};

/// The prelude's names.
pub(super) const PRELUDE: &[&str] = &["print", "eprint", "panic", "read_line", "dbg", "assert"];

/// Whether the prelude function `name` takes arguments: only `read_line` takes none.
pub(super) fn takes_arguments(name: &str) -> bool {
    name != "read_line"
}

impl Checker<'_> {
    /// Whether `name` is a function of the program or of the prelude.
    pub(super) fn is_function(&self, name: Symbol) -> bool {
        self.names.function(name).is_some() || PRELUDE.contains(&name.as_str())
    }

    /// Prelude-only `$type_name<T>() -> string`, folded to a string literal in `mono`.
    pub(super) fn prelude_type_name(
        &mut self,
        span: Span,
        written: &[ast::TypeExpr],
        args: &[ast::Arg],
    ) -> Checked {
        debug_assert!(
            span.in_prelude(),
            "$type_name is only callable from prelude"
        );
        debug_assert!(args.is_empty(), "$type_name takes no value arguments");
        let [ty_expr] = written else {
            panic!("internal compiler error: $type_name expects one type argument");
        };
        let ty = self
            .resolve(ty_expr)
            .expect("internal compiler error: $type_name type argument should resolve");
        typed(span, Type::STRING, false, Ok(tir::ExprKind::TypeName(ty)))
    }

    /// Prelude-only file intrinsics (`file_read`, `file_write`, `file_text`, `file_reason`).
    pub(super) fn prelude_file_intrinsic(
        &mut self,
        span: Span,
        callee: &ast::Ident,
        args: &[ast::Arg],
    ) -> Option<Checked> {
        let (op, ret, want) = match callee.name.as_str() {
            "file_read" => (tir::FileOp::Read, Type::I64, 1),
            "file_write" => (tir::FileOp::Write, Type::I64, 2),
            "file_text" => (tir::FileOp::Text, Type::STRING, 0),
            "file_reason" => (tir::FileOp::Reason, Type::STRING, 0),
            _ => return None,
        };
        debug_assert!(
            callee.span.in_prelude(),
            "file intrinsic `{}` is only callable from prelude",
            callee.name
        );
        debug_assert_eq!(
            args.len(),
            want,
            "file intrinsic `{}` expects {want} arguments",
            callee.name
        );
        let mut checked = Vec::with_capacity(args.len());
        for arg in args {
            let expr = self
                .value(
                    &arg.value,
                    Expectation::Required(Type::STRING, Origin::None),
                )
                .unwrap_or_else(|_| {
                    panic!(
                        "internal compiler error: prelude `{}` argument failed",
                        callee.name
                    )
                });
            checked.push(expr);
        }
        Some(typed(
            span,
            ret,
            false,
            Ok(tir::ExprKind::File { op, args: checked }),
        ))
    }

    /// A call of the prelude function `callee`; `None` when `callee` names none.
    pub(super) fn prelude_call(
        &mut self,
        span: Span,
        callee: &ast::Ident,
        args: &[ast::Arg],
        expected: Expectation,
    ) -> Option<Checked> {
        match callee.name.as_str() {
            "print" => Some(self.print(span, args, Stream::Stdout)),
            "eprint" => Some(self.print(span, args, Stream::Stderr)),
            "dbg" => Some(self.dbg(span, args, expected)),
            // The panic is the callee's, not the parentheses' around the call.
            "panic" => Some(self.panic(Span::new(callee.span.start(), span.end()), args)),
            "assert" => Some(self.assert_call(Span::new(callee.span.start(), span.end()), args)),
            "read_line" => Some(self.read_line(span, args)),
            _ => None,
        }
    }

    /// `print(x)` or `eprint(x)`, by `stream`.
    fn print(&mut self, span: Span, args: &[ast::Arg], stream: Stream) -> Checked {
        let (arg, checked, labeled) = match self.shown(
            span,
            args,
            stream.name(),
            (Expectation::None, Some(Type::UNIT)),
        ) {
            Ok(shown) => shown,
            Err(failed) => return failed,
        };
        if let Some(ty) = type_of(&checked) {
            if self.check_display(ty, arg.value.span) {
                self.warn_if_optional(&arg.value, &checked);
            }
            self.record_shown(ty, self.lang.display);
        }
        let kind = unlabeled(checked, labeled).map(|operand| tir::ExprKind::Print {
            stream,
            operand: Box::new(operand),
        });
        typed(span, Type::UNIT, false, kind)
    }

    /// `dbg(x)`, of the type of `x`, which it checks against `expected`. It does not warn when
    /// `x` is an optional: `dbg` is meant to be run.
    fn dbg(&mut self, span: Span, args: &[ast::Arg], expected: Expectation) -> Checked {
        let open_let =
            expected == Expectation::None && self.open_let_value(span) && args.len() == 1;
        let open_let_span = if open_let {
            Some(args[0].value.span)
        } else {
            self.table_state.open_let_span
        };
        let outer_waits = open_let || expected == Expectation::Member;
        let guide = (args.len() == 1)
            .then(|| {
                self.pick_guide(span)
                    .map(|(ty, allow)| (args[0].value.span, ty, allow))
            })
            .flatten();
        let outer_some = self.body.hints.flags.some_payload;
        if args.len() == 1
            && let Some((s, p)) = outer_some
            && p == span
        {
            self.body.hints.flags.some_payload = Some((s, args[0].value.span));
        }
        let shown = self.with_open_let(open_let_span, |c| {
            c.with_pick_guide(guide, |c| c.shown(span, args, "dbg", (expected, None)))
        });
        self.body.hints.flags.some_payload = outer_some;
        let (arg, checked, labeled) = match shown {
            Ok(shown) => shown,
            Err(failed) => return failed,
        };
        // As `failed_call` states, no argument settles `T` in a call with a failed part.
        // `dbg` has no receiver and takes no written type arguments, so the result is untyped.
        let ty = match &checked {
            Ok(value) => value.ty,
            Err(failed) => {
                if outer_waits && let Some(ty) = failed.ty {
                    self.table.poison_any(ty);
                }
                return Err(Poisoned::untyped(failed.reported()));
            }
        };
        let ty = self.table.resolve(ty);
        if ty.holds_infer() {
            if self.may_have_move_only() {
                self.record_copy_obligation(
                    super::generic::CopyObligation {
                        at: arg.value.span,
                        on: ty,
                        kind: super::generic::CopyObligationKind::Dbg,
                        call: None,
                    },
                    ty,
                );
            }
        } else if self.is_move_only(ty) {
            let reported = self.error(DiagnosticKind::MoveOnlyNeedsCopy {
                ty: self.type_name(ty),
                at: arg.value.span,
                reason: crate::diagnostic::MoveOnlyReason::Dbg,
            });
            return Err(Poisoned::new(Some(ty), reported));
        }
        self.dbg_shown.push((
            self.body.state.owner,
            ty,
            span,
            crate::diagnostic::ShownBy::Dbg,
        ));
        // `dbg<T>(x: T) -> T` has the type of its argument.
        let kind = unlabeled(checked, labeled).map(|operand| tir::ExprKind::Dbg {
            at: arg.value.span,
            text: Arc::from(self.source.text(arg.value.span)),
            operand: Box::new(operand),
        });
        if outer_waits && labeled.is_some() {
            self.table.poison_any(ty);
        }
        typed(span, ty, labeled.is_some(), kind)
    }

    /// The argument of a call of `function` (`print`, `eprint` or `dbg`) at `span`, checked with
    /// `expected`, with whether the arguments had a label. Every type shows through `Display` but
    /// `never`, and an `if` without an `else` whose branch has a value shows nothing. `Err` is
    /// the call's own result when its argument is wrong, which this has reported. `context` holds
    /// two parts: the type `expected` that the argument must have, and the type `ret` of the
    /// call when it fails. `dbg` has the type of its argument, so its `ret` is none.
    fn shown<'a>(
        &mut self,
        span: Span,
        args: &'a [ast::Arg],
        function: &'static str,
        (expected, ret): (Expectation, Option<Type>),
    ) -> Result<(&'a ast::Arg, Checked, Option<Reported>), Checked> {
        let labeled = self.labels(args);
        let [arg] = args else {
            let join = self.join_values(function, args);
            let kind = DiagnosticKind::PrintArgument {
                function,
                join,
                at: span,
            };
            let reported = self.diagnostics.error(kind);
            self.stray(args);
            return Err(Err(Poisoned::new(ret, reported)));
        };
        self.refuse_mut(args, Callee::Unnamed(&function));
        // The argument of `dbg` is a value position, so a member stays a member. Not `value()`: a
        // `never` argument needs its own code.
        let checked = read_jump(self.expr(&arg.value, expected));
        let error = if type_of(&checked) == Some(Type::NEVER) {
            DiagnosticKind::PrintNever {
                function,
                at: self.never_at(arg.value.span),
            }
        } else {
            let missing = if function == "dbg" {
                self.missing_dbg_value(&checked)
            } else {
                self.missing_value(&arg.value, &checked, Expectation::None, false)
            };
            match missing {
                Some((at, cause)) => DiagnosticKind::NoValue { at, cause },
                None => return Ok((arg, checked, labeled)),
            }
        };
        Err(Err(Poisoned::new(ret, self.diagnostics.error(error))))
    }

    /// The span of the `args` of a call of `function`, and one string that prints them in order
    /// with a space between. Only `print` and `eprint` get one. A string literal gives its text
    /// as written. Any other value goes in `{...}`, so none of them may hold a line break.
    fn join_values(&self, function: &str, args: &[ast::Arg]) -> Option<(Span, String)> {
        let (Some(first), Some(last)) = (args.first(), args.last()) else {
            return None;
        };
        if function == "dbg"
            || args
                .iter()
                .any(|a| a.label.is_some() || a.mut_keyword.is_some())
        {
            return None;
        }
        let mut text = String::from("\"");
        for (i, arg) in args.iter().enumerate() {
            if i > 0 {
                text.push(' ');
            }
            let written = self.source.text(arg.value.span);
            if written.contains('\n') {
                return None;
            }
            let literal = matches!(
                arg.value.kind,
                ast::ExprKind::Str(_) | ast::ExprKind::Interpolate(_)
            )
            .then(|| {
                (!written.starts_with("\"\"\""))
                    .then(|| written.strip_prefix('"')?.strip_suffix('"'))
                    .flatten()
            })
            .flatten();
            if let Some(inner) = literal {
                text.push_str(inner);
            } else {
                text.push('{');
                text.push_str(written);
                text.push('}');
            }
        }
        text.push('"');
        Some((first.value.span.to(last.value.span), text))
    }

    /// Warns when `checked`, the check of the printed `value`, is an optional: the text may be
    /// `None`. Only the type of `value` itself counts, not a type that it holds.
    pub(super) fn warn_if_optional(&mut self, value: &ast::Expr, checked: &Checked) {
        // `Some(x)` is never `None`, also when it gave an error.
        if self.body.memos.failed_some_spans.contains(&value.span)
            || matches!(
                checked,
                Ok(tir::Expr {
                    kind: tir::ExprKind::Wrap(_),
                    ..
                })
            )
        {
            return;
        }
        if let Some(ty) = type_of(checked) {
            let ty = self.table.resolve(ty);
            let result = self.result_args(ty).is_some();
            if matches!(ty.kind(), TypeKind::Optional(_)) || result {
                if self.table.default_open(ty).holds_infer() {
                    self.table_state
                        .deferred_prints
                        .push((ty, value.span, path(value)));
                } else {
                    let pass_up = result && self.would_pass_up(ty);
                    self.warn(DiagnosticKind::PrintsOptional {
                        value: path(value),
                        at: value.span,
                        result,
                        pass_up,
                    });
                }
            } else if self.table.is_open_any(ty)
                || (matches!(ty.kind(), TypeKind::Assoc(..)) && ty.holds_infer())
            {
                self.table_state
                    .deferred_prints
                    .push((ty, value.span, path(value)));
            }
        }
    }

    /// `assert(condition)` or `assert(condition, message)`, of type `unit`.
    fn assert_call(&mut self, span: Span, args: &[ast::Arg]) -> Checked {
        let labeled = self.labels(args);
        if !matches!(args.len(), 1 | 2) {
            let reported = self.error(DiagnosticKind::ArgumentCount {
                name: "assert".to_string(),
                want: 1,
                want_max: Some(2),
                found: args.len(),
                at: span,
                callee: None,
            });
            self.stray(args);
            return Err(Poisoned::typed(Type::UNIT, reported));
        }
        self.refuse_mut(args, Callee::Unnamed(&"assert"));
        let cond_arg = &args[0].value;
        let kind = match &cond_arg.kind {
            ast::ExprKind::Binary {
                op: op @ (ast::BinaryOp::Eq | ast::BinaryOp::Ne),
                op_span,
                lhs,
                rhs,
            } => self.equal_for_assert(
                cond_arg.span,
                (*op == ast::BinaryOp::Ne, *op_span),
                lhs,
                rhs,
            ),
            ast::ExprKind::Compare { operands, ops, .. }
                if operands.len() == 2 && ops.len() == 1 =>
            {
                self.compare_for_assert(cond_arg.span, operands, ops)
            }
            _ => self
                .expect(cond_arg, Expectation::Required(Type::BOOL, Origin::None))
                .map(|expr| tir::AssertKind::Bool(Box::new(expr))),
        };
        let message = match args.get(1) {
            Some(arg) => match self.message(&arg.value) {
                Ok(msg) => Ok(Some(Box::new(msg))),
                Err(failed) => Err(failed),
            },
            None => Ok(None),
        };
        let text = normalize_assert_text(
            self.source.text(cond_arg.span),
            cond_arg.span.start(),
            self.source.comments,
        );
        let checked = match (kind, message, labeled) {
            (Ok(kind), Ok(message), None) => Ok(tir::ExprKind::Assert {
                at: span,
                text,
                kind,
                message,
            }),
            (Err(failed), _, _) | (_, Err(failed), _) => Err(failed.reported()),
            (_, _, Some(reported)) => Err(reported),
        };
        typed(span, Type::UNIT, false, checked)
    }

    /// `panic(message)`, which never finishes.
    fn panic(&mut self, span: Span, args: &[ast::Arg]) -> Checked {
        self.body.state.exits += 1;
        let labeled = self.labels(args);
        let [arg] = args else {
            return self.argument_count("panic", 1, span, args, Type::NEVER);
        };
        self.refuse_mut(args, Callee::Unnamed(&"panic"));
        let message = self.message(&arg.value);
        panics(span, labeled, message)
    }

    /// `todo` or `todo(message)`, at `span`, whose keyword is at `keyword`: it panics as `panic`
    /// does, with Rust's `todo!` messages, and always gets the warning that it is left in the
    /// program.
    pub(super) fn todo(&mut self, span: Span, keyword: Span, args: &[ast::Arg]) -> Checked {
        self.body.state.exits += 1;
        self.body.state.todo = true;
        self.warn(DiagnosticKind::TodoLeft { at: keyword });
        let labeled = self.labels(args);
        let text =
            |text: &str| tir::Expr::new(tir::ExprKind::Str(Arc::from(text)), Type::STRING, keyword);
        if args.len() == 1 {
            self.refuse_mut(args, Callee::Unnamed(&"todo"));
        }
        let message = match args {
            [] => Ok(text("not yet implemented")),
            [arg] => self.message(&arg.value).map(|message| {
                let operands = vec![text("not yet implemented: "), message];
                self.spilled(keyword, Type::STRING, operands, |operands| {
                    let (lhs, rhs) = pair(operands);
                    tir::ExprKind::Concat { lhs, rhs }
                })
            }),
            _ => return self.argument_count("todo", 1, span, args, Type::NEVER),
        };
        panics(keyword, labeled, message)
    }

    /// `read_line()`, of type `string?`; it takes no arguments.
    fn read_line(&mut self, span: Span, args: &[ast::Arg]) -> Checked {
        if !args.is_empty() {
            return self.argument_count("read_line", 0, span, args, Type::optional(Type::STRING));
        }
        let ty = Type::optional(Type::STRING);
        typed(span, ty, false, Ok(tir::ExprKind::ReadLine))
    }

    /// `name`'s count error: it takes `want` arguments, and `args` is not that many. The call has
    /// the type `ret`.
    fn argument_count(
        &mut self,
        name: &str,
        want: usize,
        span: Span,
        args: &[ast::Arg],
        ret: Type,
    ) -> Checked {
        let reported = self.error(DiagnosticKind::ArgumentCount {
            name: name.to_string(),
            want,
            want_max: None,
            found: args.len(),
            at: span,
            callee: None,
        });
        self.stray(args);
        Err(Poisoned::typed(ret, reported))
    }

    /// A `panic` or `todo` message, an expression of type `string`. A value that interpolation
    /// prints, on one line, gets the fix that wraps it in a literal.
    pub(super) fn message(&mut self, arg: &ast::Expr) -> Checked {
        let checked = self.value(arg, Expectation::Required(Type::STRING, Origin::None));
        let got = match type_of(&checked) {
            Some(Type::STRING) | None => return checked,
            Some(got) => got,
        };
        let printed = got.is_number() || matches!(got, Type::BOOL | Type::CHAR);
        let reported = self.error(DiagnosticKind::Mismatch {
            want: Expected::Types(vec![self.type_name(Type::STRING)]),
            got: self.type_name(got),
            at: arg.span,
            origin: None,
            fix: (printed && self.one_line(arg.span))
                .then_some(MismatchFix::WrapInString(arg.span)),
            optional_unwrap: super::optional_unwrap(Type::STRING, got, false),
            layers: false,
            same_iterator_name: false,
        });
        Err(Poisoned::untyped(reported))
    }
}

/// The panic with `message`, which reports at the start of `span`; `labeled` when its
/// arguments had a label.
fn panics(span: Span, labeled: Option<Reported>, message: Checked) -> Checked {
    let kind = unlabeled(message, labeled).map(|message| tir::ExprKind::Panic(Box::new(message)));
    typed(span, Type::NEVER, false, kind)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScanMode {
    Code,
    String,
    ByteStr,
    MultilineString,
    Char,
    FormatSpec,
}

/// Tracks nested string literals, interpolations, format specs, char literals, and brackets
/// while scanning assert condition text.
struct AssertTextScan {
    mode: ScanMode,
    escaped: bool,
    open: Vec<u8>,
    interp_frames: Vec<usize>,
    interp_multiline: Vec<bool>,
    spec_braces: usize,
}

impl AssertTextScan {
    fn new() -> Self {
        Self {
            mode: ScanMode::Code,
            escaped: false,
            open: Vec::new(),
            interp_frames: Vec::new(),
            interp_multiline: Vec::new(),
            spec_braces: 0,
        }
    }

    fn in_code(&self) -> bool {
        self.mode == ScanMode::Code
    }

    fn at_interp_end(&self) -> bool {
        self.interp_frames
            .last()
            .is_some_and(|&base| base + 1 == self.open.len())
    }

    /// Attempts to start or skip a raw string, byte string, or multiline string at `s[i..]`.
    /// Returns the number of bytes consumed when handled.
    fn start_special_string(&mut self, s: &str, i: usize) -> Option<usize> {
        if !self.in_code() {
            return None;
        }
        let bytes = s.as_bytes();
        let b = bytes[i];
        let prev_is_ident = i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
        if !prev_is_ident {
            if b == b'r'
                && let Some((hashes, is_multiline)) = crate::lexer::raw_prefix(s, i)
            {
                return Some(skip_raw_string(s, i, 1, hashes, is_multiline) - i);
            }
            if b == b'b' {
                if let Some((hashes, _)) = crate::lexer::raw_byte_prefix(s, i) {
                    return Some(skip_raw_string(s, i, 2, hashes, false) - i);
                }
                if bytes.get(i + 1) == Some(&b'"') && bytes.get(i..i + 4) != Some(b"b\"\"\"") {
                    self.mode = ScanMode::ByteStr;
                    return Some(2);
                }
            }
        }
        if b == b'"' && bytes.get(i..i + 3) == Some(b"\"\"\"") {
            self.mode = ScanMode::MultilineString;
            return Some(3);
        }
        None
    }

    /// Steps across `s[i..]` and returns the byte count consumed.
    fn step_at(&mut self, s: &str, i: usize) -> usize {
        if let Some(len) = self.start_special_string(s, i) {
            return len;
        }
        let bytes = s.as_bytes();
        let b = bytes[i];
        if self.mode == ScanMode::MultilineString
            && !self.escaped
            && b == b'"'
            && bytes.get(i..i + 3) == Some(b"\"\"\"")
        {
            self.mode = ScanMode::Code;
            return 3;
        }
        self.step(b);
        1
    }

    fn step(&mut self, b: u8) {
        match self.mode {
            ScanMode::String | ScanMode::MultilineString => {
                if self.escaped {
                    self.escaped = false;
                } else if b == b'\\' {
                    self.escaped = true;
                } else if b == b'"' && self.mode == ScanMode::String {
                    self.mode = ScanMode::Code;
                } else if b == b'{' {
                    self.interp_frames.push(self.open.len());
                    self.interp_multiline
                        .push(self.mode == ScanMode::MultilineString);
                    self.open.push(b'{');
                    self.mode = ScanMode::Code;
                }
            }
            ScanMode::ByteStr => {
                if self.escaped {
                    self.escaped = false;
                } else if b == b'\\' {
                    self.escaped = true;
                } else if b == b'"' {
                    self.mode = ScanMode::Code;
                }
            }
            ScanMode::Char => {
                if self.escaped {
                    self.escaped = false;
                } else if b == b'\\' {
                    self.escaped = true;
                } else if b == b'\'' {
                    self.mode = ScanMode::Code;
                }
            }
            ScanMode::FormatSpec => {
                if b == b'{' {
                    self.spec_braces += 1;
                } else if b == b'}' {
                    if self.spec_braces > 0 {
                        self.spec_braces -= 1;
                    } else {
                        self.interp_frames.pop();
                        self.open.pop();
                        self.mode = if self.interp_multiline.pop().unwrap_or(false) {
                            ScanMode::MultilineString
                        } else {
                            ScanMode::String
                        };
                    }
                }
            }
            ScanMode::Code => match b {
                b'"' => self.mode = ScanMode::String,
                b'\'' => self.mode = ScanMode::Char,
                b'(' | b'[' | b'{' => self.open.push(b),
                b')' => {
                    if self.open.last() == Some(&b'(') {
                        self.open.pop();
                    }
                }
                b']' => {
                    if self.open.last() == Some(&b'[') {
                        self.open.pop();
                    }
                }
                b'}' => {
                    if self.at_interp_end() {
                        self.interp_frames.pop();
                        self.open.pop();
                        self.mode = if self.interp_multiline.pop().unwrap_or(false) {
                            ScanMode::MultilineString
                        } else {
                            ScanMode::String
                        };
                    } else if self.open.last() == Some(&b'{') {
                        self.open.pop();
                    }
                }
                b':' if self.at_interp_end() => {
                    self.spec_braces = 0;
                    self.mode = ScanMode::FormatSpec;
                }
                _ => {}
            },
        }
    }
}

/// Returns the byte offset immediately after a raw string or raw byte string starting at `start`
/// (or `s.len()`). `prefix_len` is 1 for `r` and 2 for `br`.
fn skip_raw_string(
    s: &str,
    start: usize,
    prefix_len: usize,
    hashes: usize,
    is_multiline: bool,
) -> usize {
    let bytes = s.as_bytes();
    let quote_len = if is_multiline { 3 } else { 1 };
    let mut i = start + prefix_len + hashes + quote_len;
    while i < bytes.len() {
        if bytes[i] == b'"'
            && bytes.get(i..i + quote_len + hashes).is_some_and(|tail| {
                tail[..quote_len].iter().all(|&b| b == b'"')
                    && tail[quote_len..].iter().all(|&b| b == b'#')
            })
        {
            return i + quote_len + hashes;
        }
        i += 1;
    }
    bytes.len()
}

/// Strips `//` comments at exact offsets in `comments`, collapses line breaks outside string and
/// character literals into one space, and peels outer balanced grouping parentheses.
fn normalize_assert_text(raw: &str, base: usize, comments: &[usize]) -> Arc<str> {
    let trimmed_start = raw.trim_start();
    let base = base + (raw.len() - trimmed_start.len());
    let s = trimmed_start.trim_end();
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut scan = AssertTextScan::new();
    let mut i = 0;
    let mut seg_start = 0;
    let skip_break = |i: &mut usize, out: &mut String| {
        while *i < bytes.len() && matches!(bytes[*i], b'\n' | b'\r' | b' ' | b'\t') {
            *i += 1;
        }
        if !out.is_empty() && *i < bytes.len() {
            out.push(' ');
        }
    };
    while i < bytes.len() {
        let b = bytes[i];
        if scan.in_code()
            && b == b'/'
            && bytes.get(i + 1) == Some(&b'/')
            && comments.binary_search(&(base + i)).is_ok()
        {
            out.push_str(&s[seg_start..i]);
            while out.ends_with([' ', '\t']) {
                out.pop();
            }
            i += 2;
            while i < bytes.len() && !matches!(bytes[i], b'\n' | b'\r') {
                i += 1;
            }
            skip_break(&mut i, &mut out);
            seg_start = i;
            continue;
        }
        if scan.in_code() && matches!(b, b'\n' | b'\r') {
            out.push_str(&s[seg_start..i]);
            // Trim horizontal whitespace already emitted immediately before the line break.
            while out.ends_with([' ', '\t']) {
                out.pop();
            }
            skip_break(&mut i, &mut out);
            seg_start = i;
            continue;
        }
        i += scan.step_at(s, i);
    }
    out.push_str(&s[seg_start..]);
    let mut peeled = out.trim();
    while peeled.starts_with('(') && peeled.ends_with(')') && wrapped_in_parens(peeled) {
        peeled = peeled[1..peeled.len() - 1].trim();
    }
    Arc::from(peeled)
}

/// Whether the opening `(` at byte 0 of `s` matches the closing `)` at the end of `s`.
fn wrapped_in_parens(s: &str) -> bool {
    let mut scan = AssertTextScan::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let was_code = scan.in_code();
        let b = bytes[i];
        let step = scan.step_at(s, i);
        if was_code && step == 1 && b == b')' && scan.open.is_empty() {
            return i + 1 == bytes.len();
        }
        i += step;
    }
    false
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use super::normalize_assert_text;

    #[test]
    fn normalize_assert_text_should_strip_outer_parens_and_collapse_lines() {
        assert_eq!(
            &*normalize_assert_text("((a == \"x\\\"y)\"))", 0, &[]),
            "a == \"x\\\"y)\""
        );
        assert_eq!(&*normalize_assert_text("a  \t\n  == b", 0, &[]), "a == b");
        assert_eq!(&*normalize_assert_text("(a) + (b)", 0, &[]), "(a) + (b)");
        assert_eq!(&*normalize_assert_text("(a == 1", 0, &[]), "(a == 1");
        assert_eq!(
            &*normalize_assert_text("(a // don't )\n == \"(\\\")\")", 10, &[13]),
            "a == \"(\\\")\""
        );
        assert_eq!(
            &*normalize_assert_text("(\"a // ) b\" // c ) == x\n == mk(4))", 0, &[12]),
            "\"a // ) b\" == mk(4)"
        );
        assert_eq!(
            &*normalize_assert_text("// lead\n a == 1 // tail", 0, &[0, 16]),
            "a == 1"
        );
        assert_eq!(
            &*normalize_assert_text("a // c1\n // c2\n == 1", 0, &[2, 9]),
            "a == 1"
        );
        assert_eq!(
            &*normalize_assert_text(
                "s == r\"\"\"\n    {\n      \"a\": 1\n    }\n    \"\"\"",
                0,
                &[]
            ),
            "s == r\"\"\"\n    {\n      \"a\": 1\n    }\n    \"\"\""
        );
        assert_eq!(
            &*normalize_assert_text("s == \"\"\"\n    say \"b\n    c\n    \"\"\"", 0, &[]),
            "s == \"\"\"\n    say \"b\n    c\n    \"\"\""
        );
        assert_eq!(
            &*normalize_assert_text("(s == r\"C:\\\")", 0, &[]),
            "s == r\"C:\\\""
        );
        assert_eq!(
            &*normalize_assert_text("s == r\"C:\\\"\n    && t", 0, &[]),
            "s == r\"C:\\\" && t"
        );
        assert_eq!(
            &*normalize_assert_text("s == r#\"\"\"# && t == 1\n    && u == 2", 0, &[]),
            "s == r#\"\"\"# && t == 1 && u == 2"
        );
        assert_eq!(
            &*normalize_assert_text(
                "s == \"\"\"\n    {x}\n    say \"b\n    c\n    \"\"\"\n    && t",
                0,
                &[]
            ),
            "s == \"\"\"\n    {x}\n    say \"b\n    c\n    \"\"\" && t"
        );
        assert_eq!(
            &*normalize_assert_text(
                "s == \"\"\"\n    {x:.2}\n    say \"b\n    c\n    \"\"\"\n    && t",
                0,
                &[]
            ),
            "s == \"\"\"\n    {x:.2}\n    say \"b\n    c\n    \"\"\" && t"
        );
        assert_eq!(
            &*normalize_assert_text("bs == b\"{\" && x == 1\n    && y == 2", 0, &[]),
            "bs == b\"{\" && x == 1 && y == 2"
        );
        assert_eq!(
            &*normalize_assert_text("(bs == b\"{\")", 0, &[]),
            "bs == b\"{\""
        );
        assert_eq!(
            &*normalize_assert_text("bs == br\"C:\\\"\n    && ok", 0, &[]),
            "bs == br\"C:\\\" && ok"
        );
        assert_eq!(
            &*normalize_assert_text("bs == br#\"\"\"# && x == 1\n    && y == 2", 0, &[]),
            "bs == br#\"\"\"# && x == 1 && y == 2"
        );
    }

    /// GIVEN assert condition text with interpolated strings, escaped braces, and char literals
    /// WHEN `normalize_assert_text` runs
    /// THEN it keeps string contents intact and peels outer balanced parentheses.
    #[test]
    fn normalize_assert_text_should_preserve_interpolations_escaped_braces_and_char_literals() {
        assert_eq!(
            &*normalize_assert_text("\"{get(\"https://example.com\")}\" == \"nope\"", 0, &[]),
            "\"{get(\"https://example.com\")}\" == \"nope\""
        );
        assert_eq!(
            &*normalize_assert_text("(\"{get(\"a)b\")}\" == \"nope\")", 0, &[]),
            "\"{get(\"a)b\")}\" == \"nope\""
        );
        assert_eq!(
            &*normalize_assert_text("\"{get(\"a\\nb\")}\"\n == \"nope\"", 0, &[]),
            "\"{get(\"a\\nb\")}\" == \"nope\""
        );
        assert_eq!(
            &*normalize_assert_text("\"{get(\"a\nb\")}\"\n == \"nope\"", 0, &[]),
            "\"{get(\"a\nb\")}\" == \"nope\""
        );
        assert_eq!(
            &*normalize_assert_text("(\"\\{ // ) \\}\" == \"x\")", 0, &[]),
            "\"\\{ // ) \\}\" == \"x\""
        );
        assert_eq!(
            &*normalize_assert_text("\"{{ // }}\" == \"x\"", 0, &[]),
            "\"{{ // }}\" == \"x\""
        );
        assert_eq!(
            &*normalize_assert_text("('\\'' == ')')", 0, &[]),
            "'\\'' == ')'"
        );
        assert_eq!(
            &*normalize_assert_text("(\"{x:)>4}\" == \"nope\")", 0, &[]),
            "\"{x:)>4}\" == \"nope\""
        );
        assert_eq!(
            &*normalize_assert_text(
                "(\"{if true { \"a)b\" } else { \"c\" }}\" == \"x\")",
                0,
                &[]
            ),
            "\"{if true { \"a)b\" } else { \"c\" }}\" == \"x\""
        );
        // Nested braces in format spec, unmatched closers, comment at EOF/start, CRLF at edges.
        assert_eq!(
            &*normalize_assert_text("\"{x:{a}}\" == \"y\"", 0, &[]),
            "\"{x:{a}}\" == \"y\""
        );
        assert_eq!(&*normalize_assert_text(") ] }", 0, &[]), ") ] }");
        assert_eq!(&*normalize_assert_text("a // eof", 0, &[2]), "a");
        assert_eq!(&*normalize_assert_text("a // end\r\n   ", 0, &[2]), "a");
        assert_eq!(&*normalize_assert_text("// lead\na", 0, &[0]), "a");
        assert_eq!(&*normalize_assert_text("a\r\n   ", 0, &[]), "a");
        assert_eq!(&*normalize_assert_text("a\r\nb", 0, &[]), "a b");
        assert_eq!(&*normalize_assert_text("\na", 0, &[]), "a");
    }
}
