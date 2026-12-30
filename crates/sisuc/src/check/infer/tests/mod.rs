//! Unit tests for `check::infer`.

use std::collections::VecDeque;

use super::*;
use crate::ast;
use crate::check::expectation::{Expectation, Origin};
use crate::check::tests::joins::with_checker;
use crate::check::{Checker, Poisoned};
use crate::conformance::{BudgetExhausted, spend_budget};
use crate::diagnostic::{Code, Diagnostic, DiagnosticKind, Fix};
use crate::number::{FloatType, IntType};
use crate::parser::parse_ok;
use crate::tir::TypeArgs;
use crate::types::MARK_INDEX;

mod assoc_unify;
mod core;
mod defaulting;
mod locals;
mod origins_and_edges;
mod speculative;

fn at(n: usize) -> Span {
    Span::new(n, n + 1)
}

/// The span of the `n`th `text` in `src`.
fn nth(src: &str, text: &str, n: usize) -> Span {
    let (start, _) = src
        .match_indices(text)
        .nth(n)
        .expect("the text should be in the source");
    Span::new(start, start + text.len())
}

fn literal(span: Span, value: i128) -> LiteralCheck {
    LiteralCheck {
        span,
        literal: span,
        value,
        negative: (value < 0).then_some(span),
    }
}

/// A type of `Struct 0` that holds each of `args`.
fn holding(args: &[Type]) -> Type {
    Type::intern(TypeKind::Struct(tir::StructId(0), TypeArgs::intern(args)))
}

fn root_of(table: &Table, ty: Type) -> u32 {
    let TypeKind::Infer(id) = table.shallow(ty).kind() else {
        panic!("expected an open inference variable");
    };
    table.find(id.0)
}
