//! `string`: interpolation, `+` that joins two, a chain of comparisons over them, `len()`,
//! `chars()`, `bytes()` and `words()`, and the unsafe fix to interpolate a value that `+` or
//! `string(x)` meets.
//! Conversions: `i64(x)`, `u8(x)`, `char(x)` and `f64(x)` between the scalar types, and
//! `string(cs)` from a `[char]`.

use std::fmt::Write;

use rustc_hash::FxHashMap;

use super::array::pair;
use super::call::Dot;
use super::expr::{local, no_member, path, postfix, typed, unlabeled};
use super::mut_args::Callee;
use super::{Checked, Checker, Expectation, Origin, Poisoned, block_expr, is_jumped, type_of};
use crate::ast::{self, CompareOp, ExprKind};
use crate::conformance::makes_group;
use crate::diagnostic::{
    Code, ConversionLabelKind, Definition, Diagnostic, DiagnosticKind, Expected, MismatchFix,
    MismatchOrigin, Operand, PrecisionHelp, invisible,
};
use crate::lexer::{TokenKind, lex};
use crate::source::Span;
use crate::tir::{self, Type, TypeKind};

/// The methods of a `string` and the count of their arguments: `get` takes a range, and the
/// others none.
pub(super) const METHODS: &[(&str, usize)] = &[
    ("len", 0),
    ("chars", 0),
    ("bytes", 0),
    ("words", 0),
    ("lines", 0),
    ("get", 1),
];

/// A format spec on an open local interpolation part waiting for `write_back_with_locals`
/// to settle.
#[derive(Clone, Copy)]
pub(super) struct DeferredFormat {
    interp_span: Span,
    part_index: usize,
    part_span: Span,
    spec_span: Span,
    ty: Type,
    explicit_align: bool,
    pretty: bool,
    precision: Option<u8>,
    needs_parens: bool,
}

type DeferredFormatUpdates = FxHashMap<Span, FxHashMap<usize, (Type, bool, bool)>>;

#[cfg(test)]
thread_local! {
    pub(super) static DEFERRED_FORMAT_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn patch_deferred_formats(expr: &mut tir::Expr, updates: &DeferredFormatUpdates) {
    expr.each_child_mut(&mut |child| patch_deferred_formats(child, updates));
    let span = expr.span;
    if let tir::ExprKind::Interpolate { formats, .. } = &mut expr.kind {
        #[cfg(test)]
        DEFERRED_FORMAT_STEPS.set(DEFERRED_FORMAT_STEPS.get() + 1);
        let Some(parts) = updates.get(&span) else {
            return;
        };
        for fmt in formats.iter_mut() {
            #[cfg(test)]
            DEFERRED_FORMAT_STEPS.set(DEFERRED_FORMAT_STEPS.get() + 1);
            let Some(&(resolved, explicit_align, pretty)) = parts.get(&fmt.part) else {
                continue;
            };
            let numeric = resolved.is_number();
            let by_type = !explicit_align
                && matches!(resolved.kind(), TypeKind::Param(..) | TypeKind::Assoc(..));
            if let Some(pad) = &mut fmt.pad
                && !explicit_align
            {
                pad.align = if numeric {
                    tir::Align::Right
                } else {
                    tir::Align::Left
                };
                pad.by_type = by_type;
            }
            fmt.pretty = pretty && makes_group(resolved);
            if fmt.precision.is_some() && !resolved.is_float() {
                fmt.precision = None;
            }
        }
        formats.retain(|fmt| !fmt.is_plain());
    }
}

impl Checker<'_> {
    /// `l + r` over two `string`s, which `mismatched` says were reported against.
    pub(super) fn concat(
        &mut self,
        span: Span,
        l: Checked,
        r: Checked,
        mismatched: bool,
    ) -> Checked {
        // A join that a mismatch reported is untyped: an untyped operand may have been meant as
        // a number, and a `char` or an expected type beside the join would report it again.
        let known = !mismatched;
        let (l, r) = match (l, r) {
            (Ok(l), Ok(r)) => (l, r),
            (Err(failed), _) | (_, Err(failed)) => {
                return Err(Poisoned::new(
                    known.then_some(Type::STRING),
                    failed.reported(),
                ));
            }
        };
        Ok(self.spilled(span, Type::STRING, vec![l, r], |operands| {
            let (lhs, rhs) = pair(operands);
            tir::ExprKind::Concat { lhs, rhs }
        }))
    }

    /// A string literal with interpolations. Each part is checked with no expected type, so that
    /// a part with no value is reported here. A part must have a type with a `Display`, which is
    /// every type but `never`. An optional warns. A part that never finishes makes the whole
    /// never finish.
    pub(super) fn interpolate(&mut self, span: Span, parts: &[ast::Part]) -> Checked {
        let mut ty = Type::STRING;
        let mut checked = Vec::with_capacity(parts.len());
        let mut formats = Vec::new();
        let mut never_at = None;
        let mut jumped = false;
        for (
            i,
            ast::Part {
                value: part,
                spec,
                bad_spec,
            },
        ) in parts.iter().enumerate()
        {
            let value = self.expr(part, Expectation::None);
            // Every type interpolates but `never`; an optional warns. An `if` without an `else`
            // whose branch has a value has no value to write.
            if let Some((at, cause)) = self.missing_value(part, &value, Expectation::None, false) {
                let reported = self.no_value(at, cause);
                checked.push(Err(Poisoned::untyped(reported)));
                continue;
            }
            if type_of(&value) == Some(Type::NEVER) {
                if ty != Type::NEVER {
                    // A part that is a never literal gives the part inside it.
                    #[cfg(test)]
                    super::reached("never_at for a part of a string");
                    never_at = Some(self.never_at(part.span));
                    jumped = is_jumped(&value);
                }
                ty = Type::NEVER;
                checked.push(value);
                continue;
            }
            // A spec error or a precision error is the one report of the part: it gets no
            // warning.
            let mut reported = *bad_spec;
            if let (Some(spec), Some(found)) = (spec, type_of(&value)) {
                let (format, error) = self.format(span, i, part, spec, found);
                if !format.is_plain() {
                    formats.push(format);
                }
                reported = error;
            }
            if let Some(found) = type_of(&value) {
                let shown = self.check_display(found, part.span);
                if !reported && shown {
                    self.warn_if_optional(part, &value);
                }
                self.record_shown(found, self.lang.display);
            } else if !reported {
                self.warn_if_optional(part, &value);
            }
            checked.push(value);
        }
        if let Some(at) = never_at {
            self.body.state.never_part = Some((span, at));
        }
        match checked.into_iter().collect::<Result<Vec<_>, _>>() {
            Ok(parts) => Ok(
                self.spilled(span, ty, parts, |parts| tir::ExprKind::Interpolate {
                    parts,
                    formats,
                }),
            ),
            // The literal is `never` by its first `never` part, so it is by a failed jump when
            // that part is.
            Err(failed) => Err(Poisoned {
                jumped,
                ..Poisoned::typed(ty, failed.reported())
            }),
        }
    }

    /// The format of the part `i`, `part`, of type `ty`, that `spec` gives. Without an alignment,
    /// a number pads on the left and any other value on the right; a type parameter's text pads
    /// as its type argument's does, which `mono` decides. Only an `f64` takes a precision; the
    /// result says whether a precision on another type got its error.
    fn format(
        &mut self,
        interp_span: Span,
        i: usize,
        part: &ast::Expr,
        spec: &ast::FormatSpec,
        raw_ty: Type,
    ) -> (tir::Format, bool) {
        let ty = self.table.default_open(raw_ty);
        if ty.holds_infer() || (spec.precision.is_some() && raw_ty.holds_infer()) {
            let needs_parens =
                !(postfix(part) || parenthesized(self.source.slice(part.span.range())));
            self.table_state.deferred_formats.push(DeferredFormat {
                interp_span,
                part_index: i,
                part_span: part.span,
                spec_span: spec.span,
                ty: raw_ty,
                explicit_align: spec.align.is_some(),
                pretty: spec.pretty,
                precision: spec.precision,
                needs_parens,
            });
            let pad = spec.width.map(|width| tir::Pad {
                align: spec.align.unwrap_or(tir::Align::Left),
                width,
                by_type: false,
            });
            let format = tir::Format {
                part: i,
                pad,
                precision: spec.precision,
                pretty: spec.pretty,
            };
            return (format, spec.precision.is_some());
        }
        let numeric = ty.is_number();
        let by_type =
            spec.align.is_none() && matches!(ty.kind(), TypeKind::Param(..) | TypeKind::Assoc(..));
        let pad = spec.width.map(|width| tir::Pad {
            align: spec.align.unwrap_or(if numeric {
                tir::Align::Right
            } else {
                tir::Align::Left
            }),
            width,
            by_type,
        });
        let mut precision = spec.precision;
        let error = precision.is_some() && !ty.is_float();
        if error {
            let help = self.precision_help(
                ty,
                part.span,
                spec.span,
                !(postfix(part) || parenthesized(self.source.slice(part.span.range()))),
            );
            self.error(DiagnosticKind::PrecisionNeedsF64 {
                ty: self.type_name(ty),
                at: spec.span,
                help,
            });
            precision = None;
        }
        let format = tir::Format {
            part: i,
            pad,
            precision,
            // `#` gives the same text for a type that writes one piece, so the checker drops it.
            // A type parameter keeps `#`: `mono` decides it for each type argument.
            pretty: spec.pretty && makes_group(ty),
        };
        (format, error)
    }

    fn precision_help(
        &self,
        ty: Type,
        part_span: Span,
        spec_span: Span,
        needs_parens: bool,
    ) -> Option<PrecisionHelp> {
        match ty.kind() {
            _ if ty.is_int() => Some(PrecisionHelp::Convert(
                self.source.slice(part_span.range()).to_string(),
            )),
            TypeKind::Optional(inner) if inner.is_float() => {
                let written = self.source.slice(part_span.range());
                Some(PrecisionHelp::Default {
                    // `??` binds looser than a call, a field or an index; any other part
                    // needs parentheses before it.
                    part: if needs_parens {
                        format!("({written})")
                    } else {
                        written.to_string()
                    },
                    spec: self.source.slice(spec_span.range()).to_string(),
                })
            }
            _ => None,
        }
    }

    /// Resolves deferred interpolation format specs after `write_back_with_locals` settles open
    /// locals.
    pub(super) fn finish_deferred_formats(
        &mut self,
        table: &super::infer::Table,
        deferred: Vec<DeferredFormat>,
        rewrite: impl FnOnce(&mut dyn FnMut(&mut tir::Expr)),
    ) {
        let mut updates: DeferredFormatUpdates = FxHashMap::default();
        for item in deferred {
            let resolved = self.normalize_concrete(table.default_open(item.ty));
            if resolved.holds_infer()
                || table.reported_open(item.ty)
                || table.first_conflict_in(item.ty).is_some()
            {
                continue;
            }
            let precision_bad = item.precision.is_some() && !resolved.is_float();
            if precision_bad {
                let help = self.precision_help(
                    resolved,
                    item.part_span,
                    item.spec_span,
                    item.needs_parens,
                );
                self.error(DiagnosticKind::PrecisionNeedsF64 {
                    ty: self.type_name(resolved),
                    at: item.spec_span,
                    help,
                });
            }
            updates.entry(item.interp_span).or_default().insert(
                item.part_index,
                (resolved, item.explicit_align, item.pretty),
            );
        }
        if !updates.is_empty() {
            #[cfg(test)]
            super::reached("finish_deferred_formats");
            rewrite(&mut |expr| patch_deferred_formats(expr, &updates));
        }
    }

    /// The operand `e` of the `+` over `operands`, of type `got`, which is not the `string` the
    /// other operand makes it; that operand gets a secondary label. A value that interpolation
    /// prints gets the unsafe fix to interpolate it, unless the `+` is a `compound` assignment's or
    /// a constant's, a comment between the operands would go with the text the unsafe fix removes,
    /// or an operand spans a line break, which a string literal cannot hold. The label is there
    /// only if the other operand's type, `beside` if known, is `string`: when `e` is a `string?`
    /// that makes the `+` a join, the other may be any type.
    pub(super) fn concat_mismatch(
        &self,
        e: &ast::Expr,
        got: Type,
        operands: &[&ast::Expr],
        compound: bool,
        beside: Option<Type>,
    ) -> Diagnostic {
        let printed = got.is_number() || matches!(got, Type::BOOL | Type::CHAR | Type::STRING);
        let [lhs, rhs] = operands else {
            unreachable!("`+` should have two operands");
        };
        let between = lhs.span.end()..rhs.span.start();
        let commented = self.comment_in(&[between]);
        let lines = operands.iter().any(|e| !self.one_line(e.span));
        // A literal in parentheses starts at its `(`, and is wrapped whole like any other value.
        let operand = |e: &ast::Expr| Operand {
            span: e.span,
            literal: matches!(e.kind, ExprKind::Str(_) | ExprKind::Interpolate(_))
                && self.source.quotes.binary_search(&e.span.start()).is_ok(),
        };
        let unsafe_fix =
            !(compound || self.body.state.in_constant.is_some() || !printed || commented || lines);
        let other = if e.span == lhs.span {
            rhs.span
        } else {
            lhs.span
        };
        DiagnosticKind::Mismatch {
            want: Expected::Types(vec![self.type_name(Type::STRING)]),
            got: self.type_name(got),
            at: e.span,
            origin: (beside == Some(Type::STRING)).then_some(MismatchOrigin::Concat(other)),
            fix: unsafe_fix.then(|| MismatchFix::Interpolate {
                lhs: operand(lhs),
                rhs: operand(rhs),
            }),
            optional_unwrap: super::optional_unwrap(Type::STRING, got, false),
            layers: false,
            same_iterator_name: false,
        }
        .into()
    }

    /// The mismatch of a `None` or `[]` operand of the join `lhs + rhs`, among the diagnostics
    /// from `start`, made the one a typed operand gets, with the label on the `string`.
    pub(super) fn label_join_literals(&mut self, start: usize, [lhs, rhs]: [&ast::Expr; 2]) {
        for (e, other) in [(lhs, rhs), (rhs, lhs)] {
            let got = match &e.kind {
                ExprKind::NoneLit => "None",
                ExprKind::ArrayLit(elements) if elements.is_empty() => "[]",
                _ => continue,
            };
            let want = vec![self.type_name(Type::STRING)];
            for index in start..self.diagnostics.len() {
                let d = &self.diagnostics[index];
                if d.code() != Code::Mismatch || d.span() != e.span {
                    continue;
                }
                let d = DiagnosticKind::Mismatch {
                    want: Expected::Types(want.clone()),
                    got: got.to_string(),
                    at: e.span,
                    origin: Some(MismatchOrigin::Concat(other.span)),
                    fix: None,
                    optional_unwrap: crate::diagnostic::OptionalUnwrap::None,
                    layers: false,
                    same_iterator_name: false,
                };
                self.diagnostics.rewrite(index, d.into());
            }
        }
    }

    /// Whether `span` holds no line break: see `Source::one_line`.
    pub(super) fn one_line(&self, span: Span) -> bool {
        self.source.one_line(span)
    }

    /// A chain over the `string`s `operands`, which codegen compares two at a time. Two make
    /// one `Compare`; more bind each operand once, in nested blocks that stop at the first pair
    /// that fails. `a < b < c` is
    /// `(block (let #0 a) (let #1 b) (&& (< #0 #1) (block (let #2 c) (< #1 #2))))`.
    pub(super) fn string_chain(
        &mut self,
        span: Span,
        operands: Vec<tir::Expr>,
        ops: &[CompareOp],
        cover: &[tir::BranchCover],
    ) -> tir::Expr {
        if let [op] = ops {
            return self.spilled(span, Type::BOOL, operands, |operands| {
                tir::ExprKind::Compare {
                    operands,
                    ops: vec![*op],
                    cover: Vec::new(),
                }
            });
        }
        let mut lets = Vec::new();
        let reads: Vec<_> = operands
            .into_iter()
            .map(|init| {
                let read = (self.fresh(Type::STRING), init.span);
                lets.push(tir::Stmt::Let {
                    local: read.0,
                    init,
                });
                read
            })
            .collect();
        let read = |i: usize| local(reads[i].0, Type::STRING, reads[i].1);
        let pair = |i: usize| {
            tir::Expr::new(
                tir::ExprKind::Compare {
                    operands: vec![read(i), read(i + 1)],
                    ops: vec![ops[i]],
                    cover: Vec::new(),
                },
                Type::BOOL,
                span,
            )
        };
        // From the innermost block out: each binds the right operand of the pair it tests.
        let mut rest = pair(ops.len() - 1);
        for i in (1..ops.len()).rev() {
            let bind = lets.pop().expect("each operand should have its `let`");
            let inner = block_expr(vec![bind], Some(rest), Type::BOOL, span);
            let link_cover = cover.get(i - 1).cloned().map(Box::new);
            rest = and(pair(i - 1), inner, span, link_cover);
        }
        block_expr(lets, Some(rest), Type::BOOL, span)
    }

    /// `receiver.method(args)` on a `string`, `receiver_expr` its source: `len()`, `chars()`,
    /// `bytes()`, `words()` and `get(range)`.
    pub(super) fn string_method(
        &mut self,
        span: Span,
        dot: Dot,
        (receiver, receiver_expr): (Checked, &ast::Expr),
        method: &ast::Ident,
        args: &[ast::Arg],
    ) -> Checked {
        let (ty, node): (_, fn(Box<tir::Expr>) -> tir::ExprKind) = match method.name.as_str() {
            "get" => return self.string_get((span, dot), (receiver, receiver_expr), args),
            "len" => (Type::I64, tir::ExprKind::Len),
            "chars" => (Type::array(Type::CHAR), tir::ExprKind::Chars),
            "bytes" => (Type::array(Type::U8), tir::ExprKind::Bytes),
            "words" => (Type::array(Type::STRING), tir::ExprKind::Words),
            "lines" => (Type::array(Type::STRING), tir::ExprKind::Lines),
            _ => {
                if let Some(&reported) = self.rejected_methods.get(&method.name) {
                    return self.call_of_rejected_method(method, args, reported);
                }
                let owner = self.type_name(dot.owner(Type::STRING));
                let d = no_member(
                    Definition::Method,
                    owner,
                    method,
                    METHODS.iter().map(|&(m, _)| m),
                );
                return self.rejected_lookup(d, method, args);
            }
        };
        if !args.is_empty() {
            let d = DiagnosticKind::ArgumentCount {
                name: self.method_name(Type::STRING, method.name.as_str()),
                want: 0,
                want_max: None,
                found: args.len(),
                at: span,
                callee: None,
            };
            return self.rejected(d.into(), args, Some(ty));
        }
        let kind = receiver
            .map(|r| node(Box::new(r)))
            .map_err(|failed| failed.reported());
        typed(span, ty, false, kind)
    }

    fn conversion_sources(
        to: Type,
        out: &mut [Type; crate::number::NumberType::COUNT + 2],
    ) -> &[Type] {
        let mut len = 0;
        for rule in crate::number::CONVERSIONS {
            if rule.to == to {
                out[len] = rule.from;
                len += 1;
            }
        }
        if to.is_int() {
            out[len] = Type::STRING;
            len += 1;
        }
        &out[..len]
    }

    /// Returns whether `expr` is a direct SE-0213 typed literal argument for `to`.
    ///
    /// Accepts an integer literal with optional leading `-`.
    /// For float targets, accepts a float literal with optional `-` and no inner parens.
    fn is_typed_literal_arg(&self, expr: &ast::Expr, to: Type) -> bool {
        match &expr.kind {
            ExprKind::Int { .. } => to.is_number(),
            ExprKind::Float(_) => to.is_float(),
            ExprKind::Unary {
                op: ast::UnaryOp::Neg,
                operand,
            } if matches!(operand.kind, ExprKind::Float(_)) => {
                to.is_float() && !self.source.parens.contains_key(&operand.span.start())
            }
            _ => false,
        }
    }

    /// `to(arg)` or `to(wrapping: arg)`: converts between number types, `i64` and `char`, or
    /// `[char]` and `string`. A plain number conversion with a direct literal argument types that
    /// literal as `to` (SE-0213). `wrapping:` keeps the low bits between integer types and never
    /// fails. A failed argument with no type leaves an integer conversion untyped.
    #[expect(
        clippy::too_many_lines,
        reason = "conversion typing, wrapping labels, SE-0213 literals, and diagnostics share one flow"
    )]
    pub(super) fn convert(
        &mut self,
        span: Span,
        name: Span,
        to: Type,
        args: &[ast::Arg],
    ) -> Checked {
        let [arg] = args else {
            let _ = self.labels(args);
            let reported = self.error(DiagnosticKind::ArgumentCount {
                name: to.to_string(),
                want: 1,
                want_max: None,
                found: args.len(),
                at: span,
                callee: None,
            });
            self.stray(args);
            return Err(Poisoned::untyped(reported));
        };
        let label = arg.label.as_ref();
        let wrapping_label = label.is_some_and(|l| l.name.as_str() == "wrapping");
        if label.is_none() {
            self.refuse_mut(args, Callee::Unnamed(&self.source.text(name)));
        }
        let chars = [Type::array(Type::CHAR)];
        let mut derived_buf = [Type::UNIT; crate::number::NumberType::COUNT + 2];
        let derived = Self::conversion_sources(to, &mut derived_buf);
        let from: &[Type] = if to == Type::STRING { &chars } else { derived };
        let typed_literal =
            label.is_none() && to.is_number() && self.is_typed_literal_arg(&arg.value, to);
        let expected = if to == Type::STRING {
            Expectation::Required(chars[0], Origin::None)
        } else if typed_literal {
            Expectation::Required(to, Origin::None)
        } else {
            Expectation::None
        };
        let mut checked = self.value(&arg.value, expected);
        // No conversion takes a `unit`, and a scalar one expects no type unless SE-0213 applies.
        checked = self.refuse_unit(&arg.value, checked);
        if !typed_literal
            && let Some(ty) = type_of(&checked)
            && ty.holds_infer()
        {
            self.settle_convert_arg(&mut checked, ty, from, to, arg.value.span)?;
        }
        let arg_ty = type_of(&checked);
        let wrapping_int = wrapping_label && to.is_int() && arg_ty.is_some_and(Type::is_int);
        let labeled = if let Some(label) = label {
            if wrapping_int || (wrapping_label && to.is_int() && arg_ty.is_none()) {
                self.refuse_mut(args, Callee::Wrapping(&self.source.text(name)));
                None
            } else {
                let kind = if wrapping_label {
                    ConversionLabelKind::WrappingNonInt
                } else if to.is_int() && arg_ty.is_some_and(Type::is_int) {
                    ConversionLabelKind::IntOther {
                        to: self.type_name(to),
                        label: label.name.to_string(),
                    }
                } else {
                    ConversionLabelKind::NonIntOther
                };
                Some(self.error(DiagnosticKind::ConversionLabel {
                    at: label.span,
                    kind,
                }))
            }
        } else {
            None
        };
        let fails = if wrapping_int || typed_literal {
            false
        } else {
            match arg_ty {
                Some(Type::STRING) if to.is_int() => true,
                Some(from_ty) => crate::number::CONVERSIONS
                    .iter()
                    .any(|r| r.to == to && r.from == from_ty && r.fallible),
                None => {
                    !derived.is_empty()
                        && crate::number::CONVERSIONS
                            .iter()
                            .filter(|r| r.to == to)
                            .all(|r| r.fallible)
                }
            }
        };
        // The head, `to(`, and the tail, `)`, are the text a rewrite of the call deletes.
        let head = span.start()..arg.value.span.start();
        let tail = arg.value.span.end()..span.end();
        let d = match arg_ty {
            Some(ty) if ty == to && !typed_literal => {
                // A comment in the head or the tail keeps its line break, which must stay in
                // brackets: the value stays grouped.
                let grouped = !single_term(&arg.value) || self.comment_in(&[head.clone(), tail]);
                DiagnosticKind::AlreadyConverted {
                    value: path(&arg.value).or_else(|| self.literal_name(&arg.value)),
                    ty: self.type_name(to),
                    at: arg.value.span,
                    conversion: span,
                    grouped,
                    labeled: label.is_some(),
                    head: self.source.removal_parts(Span::new(name.start(), head.end)),
                }
                .into()
            }
            // The one type `x` should have is offered a conversion to it, or for a `string`,
            // interpolation of the value.
            Some(ty) if !typed_literal && !from.contains(&ty) => match *from {
                [only] if to == Type::STRING => {
                    self.string_call_mismatch(span, &arg.value, ty, only, &[head, tail])
                }
                [only] => self.mismatch(arg.value.span, Some(&arg.value), only, ty, Origin::None),
                _ if to.is_number() => DiagnosticKind::ConvertMismatch {
                    to: self.type_name(to),
                    got: self.type_name(ty),
                    takes_char: to == Type::I64,
                    takes_string: to.is_int(),
                    at: arg.value.span,
                    char_through_i64: (ty == Type::CHAR
                        && to != Type::I64
                        && self.one_line(arg.value.span))
                    .then(|| self.source.line_text(arg.value.span)),
                }
                .into(),
                _ => DiagnosticKind::Mismatch {
                    want: Expected::Types(from.iter().map(|&ty| self.type_name(ty)).collect()),
                    got: self.type_name(ty),
                    at: arg.value.span,
                    origin: None,
                    fix: None,
                    optional_unwrap: crate::diagnostic::OptionalUnwrap::None,
                    layers: false,
                    same_iterator_name: false,
                }
                .into(),
            },
            _ if fails && self.body.state.in_constant.is_some() => {
                let fix = self
                    .body
                    .state
                    .in_constant
                    .as_ref()
                    .and_then(|site| site.literal(span, to, checked.ok()?, &self.table));
                let reported = self.error(DiagnosticKind::ConversionInConstant {
                    to: self.type_name(to),
                    at: span,
                    fix,
                });
                return Err(Poisoned::typed(to, reported));
            }
            _ => {
                if typed_literal {
                    return typed(
                        span,
                        to,
                        labeled.is_some(),
                        unlabeled(checked, labeled).map(|expr| expr.kind),
                    );
                }
                // A fallible integer conversion leaves an untyped failed argument untyped.
                let unknown = !wrapping_int && to.is_int() && arg_ty.is_none();
                let kind = unlabeled(checked, labeled).map(|arg| {
                    if to == Type::STRING {
                        tir::ExprKind::FromChars(Box::new(arg))
                    } else {
                        tir::ExprKind::Convert {
                            operand: Box::new(arg),
                            wrapping: wrapping_int,
                        }
                    }
                });
                let ty = if fails { Type::optional(to) } else { to };
                return typed(span, ty, labeled.is_some() || unknown, kind);
            }
        };
        Err(Poisoned::untyped(self.diagnostics.error(d)))
    }

    /// Settles an open conversion argument `ty` against the accepted source types `from`.
    fn settle_convert_arg(
        &mut self,
        checked: &mut Checked,
        ty: Type,
        from: &[Type],
        to: Type,
        at: Span,
    ) -> Result<(), Poisoned> {
        let settled = if let [only] = *from {
            if self.unify_use(ty, only, at).is_ok() {
                only
            } else {
                let closed = self.table.default_open(ty);
                if closed == to {
                    let _ = self.unify_use(ty, closed, at);
                } else {
                    self.table.poison(ty);
                }
                closed
            }
        } else {
            let closed = self.table.default_open(ty);
            if closed.holds_infer() {
                return Err(Poisoned::untyped(self.report_open_use(at, ty)));
            }
            let _ = self.unify_use(ty, closed, at);
            closed
        };
        match checked {
            Ok(expr) => expr.ty = settled,
            Err(failed) => failed.ty = Some(settled),
        }
        Ok(())
    }

    /// `string(arg)` where `arg`, of type `got`, is not a `want`. A value that interpolation
    /// prints is offered `"{arg}"` instead, unless a comment sits in `deleted`, the text the
    /// rewrite replaces, or the argument spans a line break, which a string literal cannot hold.
    fn string_call_mismatch(
        &mut self,
        call: Span,
        arg: &ast::Expr,
        got: Type,
        want: Type,
        deleted: &[std::ops::Range<usize>],
    ) -> Diagnostic {
        let printed = got.is_number() || matches!(got, Type::BOOL | Type::CHAR);
        let commented = self.comment_in(deleted);
        if !printed || commented || !self.one_line(arg.span) {
            return self.mismatch(arg.span, Some(arg), want, got, Origin::None);
        }
        DiagnosticKind::Mismatch {
            want: Expected::Types(vec![self.type_name(want)]),
            got: self.type_name(got),
            at: arg.span,
            origin: None,
            fix: Some(MismatchFix::InterpolateCall {
                call,
                arg: arg.span,
            }),
            optional_unwrap: crate::diagnostic::OptionalUnwrap::None,
            layers: false,
            same_iterator_name: false,
        }
        .into()
    }
}

impl Checker<'_> {
    /// The name of `e` in a message when it is a string literal that starts at its quote: a
    /// literal in parentheses starts at its `(` and has no name, nor has an interpolation.
    fn literal_name(&self, e: &ast::Expr) -> Option<String> {
        (matches!(e.kind, ExprKind::Str(_))
            && self.source.quotes.binary_search(&e.span.start()).is_ok())
        .then(|| literal(self.source.text(e.span)))
    }
}

/// The name of a string literal in a message: its `spelling` in the source, with each raw
/// character the user cannot see but a space written as an escape that decodes to it. Any other
/// text stays as written, so a message never shows text that is not in the file.
fn literal(spelling: &str) -> String {
    let mut named = String::new();
    for c in spelling.chars() {
        match c {
            '\t' => named.push_str("\\t"),
            '\r' => named.push_str("\\r"),
            '\0' => named.push_str("\\0"),
            c if c != ' ' && invisible(c) => write!(named, "\\u{{{:X}}}", u32::from(c))
                .expect("writing to a `String` should never fail"),
            c => named.push(c),
        }
    }
    named
}

/// Whether `e` is one term as written: a name, a literal, a call, a field or index read, or an
/// expression in parentheses. Anything else needs its parentheses once it sits beside other code.
/// A parenthesized node is the only one whose span reaches past its parts.
pub(super) fn single_term(e: &ast::Expr) -> bool {
    match &e.kind {
        ExprKind::Int { .. }
        | ExprKind::Float(_)
        | ExprKind::Bool(_)
        | ExprKind::Char(_)
        | ExprKind::Byte(_)
        | ExprKind::ByteStr(_)
        | ExprKind::Str(_)
        | ExprKind::Interpolate(_)
        | ExprKind::Name(_)
        | ExprKind::Applied { .. }
        | ExprKind::SelfValue
        | ExprKind::NoneLit
        | ExprKind::DotVariant { .. }
        | ExprKind::Call { .. }
        | ExprKind::Todo { .. }
        | ExprKind::Field { .. }
        | ExprKind::MethodCall { .. }
        | ExprKind::Index { .. }
        | ExprKind::ArrayLit(_)
        | ExprKind::ArrayFill { .. } => true,
        ExprKind::Binary { lhs, rhs, .. } | ExprKind::Coalesce { lhs, rhs, .. } => {
            e.span != lhs.span.to(rhs.span)
        }
        // A `bool`, which no conversion holds: never reached, and grouping is always right.
        // A jump has no value to convert either.
        ExprKind::Compare { .. }
        | ExprKind::Return { .. }
        | ExprKind::Break { .. }
        | ExprKind::Continue { .. } => false,
        ExprKind::Unary { operand, .. } | ExprKind::Move { operand, .. } => {
            e.span.end() != operand.span.end()
        }
        ExprKind::Fail { operand, .. } => e.span.end() != operand.span.end(),
        ExprKind::Try { question, .. } => e.span.end() != question.end(),
        ExprKind::Range(range) => e.span != range.span,
        ExprKind::Block(block) => e.span != block.span,
        ExprKind::Loop { body, .. } => e.span.end() != body.span.end(),
        // The keyword starts it, unless parentheses do.
        ExprKind::Match { keyword, .. } => e.span.start() != keyword.start(),
        ExprKind::Is {
            scrutinee, pattern, ..
        } => e.span != scrutinee.span.to(pattern.span),
        ExprKind::If {
            then_block,
            else_block,
            ..
        } => e.span.end() != else_block.as_ref().unwrap_or(then_block).span.end(),
        ExprKind::Closure(closure) => e.span != closure.params_span.to(closure.body.span),
    }
}

/// `lhs && rhs`, at `span`.
fn and(
    lhs: tir::Expr,
    rhs: tir::Expr,
    span: Span,
    cover: Option<Box<tir::BranchCover>>,
) -> tir::Expr {
    tir::Expr::new(
        tir::ExprKind::Binary {
            op: tir::BinaryOp::And,
            lhs: Box::new(lhs),
            rhs: Box::new(rhs),
            cover,
        },
        Type::BOOL,
        span,
    )
}

/// Whether `written` is one expression in a pair of parentheses: its first `(` closes at its last
/// token, so `(a ?? b)` is and `(a) ?? (b)` is not.
fn parenthesized(written: &str) -> bool {
    lex(written).is_ok_and(|lexed| {
        let body: Vec<_> = (lexed.tokens.iter().map(|token| &token.kind))
            .filter(|kind| !matches!(kind, TokenKind::Eof | TokenKind::Newline))
            .collect();
        let mut depth = 0_usize;
        // No parenthesis closes back to depth 0 before the last token.
        let open = body.iter().take(body.len().saturating_sub(1)).all(|kind| {
            match kind {
                TokenKind::LParen => depth += 1,
                TokenKind::RParen => depth = depth.saturating_sub(1),
                _ => {}
            }
            depth > 0
        });
        open && body.first() == Some(&&TokenKind::LParen)
            && body.last() == Some(&&TokenKind::RParen)
    })
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use super::*;
    use crate::lexer::lex;

    #[test]
    fn fail_and_try_should_be_single_term_only_in_parentheses() {
        let operand = Box::new(ast::Expr {
            kind: ExprKind::Name(crate::symbol::Symbol::intern("x")),
            span: Span::new(6, 7),
        });
        for (span, single) in [(Span::new(1, 7), false), (Span::new(0, 8), true)] {
            let e = ast::Expr {
                kind: ExprKind::Fail {
                    keyword: Span::new(1, 5),
                    operand: operand.clone(),
                },
                span,
            };
            assert_eq!(single_term(&e), single, "fail {span:?}");
        }
        let try_op = Box::new(ast::Expr {
            kind: ExprKind::Name(crate::symbol::Symbol::intern("x")),
            span: Span::new(1, 2),
        });
        for (span, single) in [(Span::new(1, 3), false), (Span::new(0, 4), true)] {
            let e = ast::Expr {
                kind: ExprKind::Try {
                    operand: try_op.clone(),
                    question: Span::new(2, 3),
                },
                span,
            };
            assert_eq!(single_term(&e), single, "try {span:?}");
        }
    }

    /// Beside other code, a `match` needs its parentheses, and a parenthesized one has them.
    #[test]
    fn a_match_is_one_term_only_in_parentheses() {
        let keyword = Span::new(1, 6);
        let scrutinee = ast::Expr {
            kind: ExprKind::Name(crate::symbol::Symbol::intern("x")),
            span: Span::new(7, 8),
        };
        for (span, single) in [(Span::new(1, 20), false), (Span::new(0, 21), true)] {
            let e = ast::Expr {
                kind: ExprKind::Match {
                    keyword,
                    scrutinee: Box::new(scrutinee.clone()),
                    arms: Vec::new(),
                    close: span,
                },
                span,
            };
            assert_eq!(single_term(&e), single, "{span:?}");
        }
    }

    /// The name of a literal is its spelling, with each raw character the user cannot see written
    /// as an escape that decodes to it.
    #[test]
    fn literal_name_should_keep_the_spelling_and_escape_unseen_characters() {
        // (the spelling, what its name is when that is not the spelling)
        for (spelling, named) in [
            ("\"\\u{61}\"", None),
            ("\"hi!\"", None),
            ("\"\\{\\}\"", None),
            ("\"\\\\\\\"\"", None),
            ("\"a\\tb\"", None),
            ("\"a\tb\"", Some("\"a\\tb\"")),
            (
                "\"\u{7}\u{1B}\u{7F}\u{85}\"",
                Some("\"\\u{7}\\u{1B}\\u{7F}\\u{85}\""),
            ),
            ("\"a\rb\0\"", Some("\"a\\rb\\0\"")),
            ("\"é😀\"", None),
            (
                "\"a b\u{AD}\u{2028}\u{FEFF}\"",
                Some("\"a b\\u{AD}\\u{2028}\\u{FEFF}\""),
            ),
        ] {
            let name = literal(spelling);
            assert_eq!(name, named.unwrap_or(spelling));
            let source = lex(spelling).expect("the spelling should lex");
            let lexed = lex(&name).expect("the name should lex");
            assert_eq!(lexed.tokens[0].kind, source.tokens[0].kind, "{name}");
            assert!(lexed.diagnostics.is_empty(), "{name}");
            assert!(!name.chars().any(|c| c != ' ' && invisible(c)), "{name}");
        }
    }

    #[test]
    fn parenthesized_should_distinguish_single_grouped_expressions() {
        assert!(parenthesized("(a + b)"));
        assert!(parenthesized("((a))"));
        assert!(!parenthesized(""));
        assert!(!parenthesized("x"));
        assert!(!parenthesized("(a) + (b)"));
        assert!(!parenthesized("(a"));
    }
}
