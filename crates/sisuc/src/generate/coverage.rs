//! The coverage test of ADR 0033: programs generated from fixed seeds check clean, and between
//! them hold every variant of the syntax tree's, the typed tree's and the types' enums, every
//! built-in method on each receiver, every prelude function and `f64` constant, each value of
//! the syntax tree's `bool` fields, and the literal forms only the text shows. Each enum is read
//! with `syn`, so a new variant fails the test until a rule writes it. The walkers match without
//! a `_` arm, so a new variant does not compile until they record it.

use std::fmt::Write as _;
use std::rc::Rc;
use std::sync::OnceLock;

use arbitrary::Unstructured;
use inkwell::context::Context;
use rustc_hash::{FxHashMap, FxHashSet};

use super::item::{MAX_ALIASES, MAX_INTERFACES, MAX_KNOWN, MAX_REQUIREMENTS, MOST};
use super::scope::{
    Adds, Applied, Const, Enum, Field, Func, MAX_MUT_LEN, Nodes, RESULT, Scope, Struct, Ty, Var,
    Variant,
};
use super::stmt::MAX_BLOCKS;
use super::writer::{Rewrite, Site, Writer, allowed};
use super::{
    Answer, BUDGET, Cost, DEPTHS, FUEL, Gen, MAIN_ARGS_GATE, MAX_BOUND, MAX_NESTING, MAX_SIZE,
    generate,
};
use crate::check::{self, prelude_function_names};
use crate::codegen::{LEN_WORDS, OptLevel, compile, target_machine};
use crate::conformance::RESOLVE_ALL_CALLS;
use crate::diagnostic::Severity;
use crate::front_end::{PRELUDE_SOURCE, front_end, prelude_program};
use crate::lang::STRING_CHAIN_LINKS;
use crate::mir::{BORROW_ADAPTER_COPIES, PRELUDE_OPERANDS, TAIL_ARGUMENTS, VALUE_THUNK_COPIES};
use crate::number::{FloatType, IntType, NumberType};
use crate::symbol::Symbol;
use crate::types::{Type, TypeKind};
use crate::{ast, lexer, parser, tir};

/// How many seeds, and how many bytes each holds.
pub(crate) const SEEDS: u64 = 64;
/// How many seeds a test reads at most while it looks for a construct that no seed of its fixed
/// set holds yet. A change to a cadence in the generator moves a construct to another seed.
pub(crate) const SEARCH_SEEDS: u64 = 16 * SEEDS;
/// How many seeds a fuzz run reads. `scripts/fuzz_seeds.py` writes them as files, and is a copy of
/// `seed`: a shell step cannot call a test-only function.
pub(crate) const FUZZ_SEEDS: u64 = 128;
const SEED_LEN: usize = 4_096;

/// What no generated program holds, and why.
const EXCLUDED: &[(&str, &str)] = &[
    (
        "tir::ChildMut::Expr",
        "a private traversal mode of `tir::Expr::each_child_with_mut`",
    ),
    (
        "tir::ChildMut::Stmt",
        "a private traversal mode of `tir::Expr::each_child_with_mut`",
    ),
    (
        "ast::BrokenKind::Function",
        "only an item with a syntax error is broken",
    ),
    (
        "ast::BrokenKind::Struct",
        "only an item with a syntax error is broken",
    ),
    (
        "ast::BrokenKind::Enum",
        "only an item with a syntax error is broken",
    ),
    (
        "ast::BrokenKind::Constant",
        "only an item with a syntax error is broken",
    ),
    (
        "ast::BrokenKind::Alias",
        "only an item with a syntax error is broken",
    ),
    (
        "ast::BrokenKind::Interface",
        "only an item with a syntax error is broken",
    ),
    (
        "ast::BrokenKind::Extend",
        "only an item with a syntax error is broken",
    ),
    (
        "ast::Broken.has_test = false",
        "only an item with a syntax error is broken",
    ),
    (
        "ast::Broken.has_test = true",
        "only an item with a syntax error is broken",
    ),
    (
        "ast::Bound::Name",
        "a named range bound is an error (E0126)",
    ),
    ("ast::AttrValue::Word", "only a mistake has one"),
    ("ast::AttrValue::Bool", "no attribute takes one yet"),
    (
        "types::Step::FnRest",
        "a private worklist item of `types::write_steps`, which is no type",
    ),
    (
        "types::Step::Arrow",
        "a private worklist item of `types::write_steps`, which is no type",
    ),
    (
        "types::Step::Bar",
        "a private worklist item of `types::write_steps`, which is no type",
    ),
    (
        "types::Step::Paren",
        "a private worklist item of `types::write_steps`, which is no type",
    ),
    (
        "tir::CompileMode::Check",
        "a build mode, not a program construct",
    ),
    (
        "tir::CompileMode::Program",
        "a build mode, not a program construct",
    ),
    (
        "tir::CompileMode::Test",
        "a build mode, not a program construct",
    ),
    (
        "tir::CompileMode::Verify",
        "a build mode, not a program construct",
    ),
    (
        "tir::CoverOrigin::If",
        "coverage metadata, not a program construct",
    ),
    (
        "tir::CoverOrigin::LetElse",
        "coverage metadata, not a program construct",
    ),
    (
        "tir::CoverOrigin::LogicalAnd",
        "coverage metadata, not a program construct",
    ),
    (
        "tir::CoverOrigin::LogicalOr",
        "coverage metadata, not a program construct",
    ),
    (
        "tir::CoverOrigin::Coalesce",
        "coverage metadata, not a program construct",
    ),
    (
        "tir::CoverOrigin::OptionalChain",
        "coverage metadata, not a program construct",
    ),
    (
        "tir::CoverOrigin::CompareChain",
        "coverage metadata, not a program construct",
    ),
    (
        "ast::Part.bad_spec = true",
        "only a format spec with an error sets it",
    ),
    (
        "ast::FieldDecl.mutable = true",
        "struct fields cannot be declared mut after class removal",
    ),
    (
        "types::Step::Type",
        "a private worklist item of `types::write_steps`, which is no type",
    ),
    (
        "types::Step::Close",
        "a private worklist item of `types::write_steps`, which is no type",
    ),
    (
        "types::Step::Rest",
        "a private worklist item of `types::write_steps`, which is no type",
    ),
    (
        "types::Step::Assoc",
        "a private worklist item of `types::write_steps`, which is no type",
    ),
    (
        "types::Head::Struct",
        "the key by which `types::write_type` asks for a name, which is no type",
    ),
    (
        "types::Head::Enum",
        "the key by which `types::write_type` asks for a name, which is no type",
    ),
    (
        "types::Head::Interface",
        "the key by which `types::write_type` asks for a name, which is no type",
    ),
    (
        "types::Head::Assoc",
        "the key by which `types::write_type` asks for a name, which is no type",
    ),
    (
        "types::Nominal::Struct",
        "a helper view of `types::TypeKind::Struct`, which is no type",
    ),
    (
        "types::Nominal::Enum",
        "a helper view of `types::TypeKind::Enum`, which is no type",
    ),
    (
        "types::Nominal::Any",
        "a helper view of `types::TypeKind::Any`, which is no type",
    ),
    (
        "types::TypeKind::Infer",
        "an inference variable never leaves the checker: `write_back` replaces it",
    ),
    (
        "tir::Node::Stmt",
        "a visitor event of `tir::Block::visit_nodes`, not an IR node variant",
    ),
    (
        "tir::Node::Expr",
        "a visitor event of `tir::Block::visit_nodes`, not an IR node variant",
    ),
    (
        "tir::Node::Pattern",
        "a visitor event of `tir::Block::visit_nodes`, not an IR node variant",
    ),
    (
        "prelude method IoError.convert",
        "generated programs do not perform host file I/O",
    ),
    (
        "prelude read_file",
        "generated programs do not perform host file I/O",
    ),
    (
        "prelude write_file",
        "generated programs do not perform host file I/O",
    ),
    (
        "tir::ExprKind::File",
        "a prelude-only intrinsic for host file I/O",
    ),
    (
        "tir::FileOp::Read",
        "a prelude-only intrinsic for host file I/O",
    ),
    (
        "tir::FileOp::Write",
        "a prelude-only intrinsic for host file I/O",
    ),
    (
        "tir::FileOp::Text",
        "a prelude-only intrinsic for host file I/O",
    ),
    (
        "tir::FileOp::Reason",
        "a prelude-only intrinsic for host file I/O",
    ),
];

/// The receivers of the built-in methods `check/number.rs` does not list, by their typed
/// tree's variant.
const RECEIVERS: &[(&str, &[&str])] = &[
    ("tir::ExprKind::Len", &["String", "Array"]),
    ("tir::ExprKind::Chars", &["String"]),
    ("tir::ExprKind::Bytes", &["String"]),
    (
        "tir::ExprKind::ToBytes",
        &[
            "I8", "I16", "I32", "I64", "U8", "U16", "U32", "U64", "F32", "F64",
        ],
    ),
    ("tir::ExprKind::Words", &["String"]),
    ("tir::ExprKind::Lines", &["String"]),
    ("tir::ExprKind::FromChars", &["Array"]),
    // A range index, and a string's `get`, which is a `Slice` that cannot fail.
    ("tir::ExprKind::Slice", &["String", "Array"]),
    ("tir::ExprKind::Slice safe", &["String"]),
];

/// How many lengths of an array the walk tries a generated range on.
const SAMPLE_LENS: usize = 12;

/// Whether `function` copies an `any` local and calls a `mut self` `DynCall` on either local.
/// Rejects pairs overwritten before the call or whose sibling is not read afterward.
fn has_shared_any_mut_call(function: &tir::Function) -> bool {
    let mut copies = Vec::new();
    let mut calls = Vec::new();
    let mut assigned: FxHashMap<tir::LocalId, Vec<usize>> = FxHashMap::default();
    let mut last_read = FxHashMap::default();
    for (i, stmt) in function.body.stmts.iter().enumerate() {
        if let tir::Stmt::Let { local, init } = stmt
            && let tir::ExprKind::Local(src) = init.kind
            && matches!(function.locals[src.0].ty.kind(), TypeKind::Any(..))
        {
            copies.push((i, *local, src));
        }
        if let tir::Stmt::Assign {
            place: tir::Place::Local(id),
            ..
        } = stmt
        {
            assigned.entry(*id).or_default().push(i);
        }
        if let tir::Stmt::Expr(expr) | tir::Stmt::Let { init: expr, .. } = stmt
            && let tir::ExprKind::MutCall { call, muts, .. } = &expr.kind
            && matches!(
                &call.kind,
                tir::ExprKind::DynCall { modes: flags, .. }
                    if flags.first() == Some(&tir::DynArgMode::Mut)
            )
            && let Some(part) = muts.first()
            && let tir::ExprKind::Local(target) = part.read.kind
            && function.locals[target.0].mutable
        {
            calls.push((i, target));
        }
        stmt.visit_nodes(&mut |node| {
            if let tir::Node::Expr(expr) = node
                && let tir::ExprKind::Local(id) = expr.kind
            {
                last_read.insert(id, i);
            }
        });
    }
    if let Some(tail) = &function.body.value {
        let tail_i = function.body.stmts.len();
        tail.visit_nodes(&mut |node| {
            if let tir::Node::Expr(expr) = node
                && let tir::ExprKind::Local(id) = expr.kind
            {
                last_read.insert(id, tail_i);
            }
        });
    }
    let overwritten = |id: tir::LocalId, from: usize, to: usize| {
        assigned
            .get(&id)
            .is_some_and(|steps| steps.iter().any(|&at| (from..to).contains(&at)))
    };
    calls.iter().any(|&(call_i, target)| {
        copies.iter().any(|&(copy_i, dst, src)| {
            let sibling = if dst == target {
                src
            } else if src == target {
                dst
            } else {
                return false;
            };
            copy_i < call_i
                && !overwritten(dst, copy_i, call_i)
                && !overwritten(src, copy_i, call_i)
                && last_read.get(&sibling).is_some_and(|&at| at > call_i)
        })
    })
}

/// Returns `(place_ty, has_some, touches_struct, crosses_boxed_some, is_boxed_field)` for `place`.
fn safe_place_flags(
    structs: &[tir::Struct],
    locals: &[tir::Local],
    place: &tir::Place,
) -> Option<(Type, bool, bool, bool, bool)> {
    match place {
        tir::Place::Local(id) => Some((locals.get(id.0)?.ty, false, false, false, false)),
        tir::Place::Index { base, .. } => {
            let (ty, has_some, is_struct, boxed_some, _) = safe_place_flags(structs, locals, base)?;
            let TypeKind::Array(elem) = ty.kind() else {
                return None;
            };
            Some((elem, has_some, is_struct, boxed_some, false))
        }
        tir::Place::StructField { base, index } => {
            let (ty, has_some, _, boxed_some, _) = safe_place_flags(structs, locals, base)?;
            let TypeKind::Struct(id, args) = ty.kind() else {
                return None;
            };
            let field = structs.get(id.0)?.fields.get(*index)?;
            Some((
                field.ty.subst(args.get()),
                has_some,
                true,
                boxed_some,
                field.boxed,
            ))
        }
        tir::Place::Some(base) => {
            let (ty, _, is_struct, boxed_some, is_boxed_field) =
                safe_place_flags(structs, locals, base)?;
            let TypeKind::Optional(inner) = ty.kind() else {
                return None;
            };
            let inner_struct = matches!(inner.kind(), TypeKind::Struct(..));
            Some((
                inner,
                true,
                is_struct || inner_struct,
                boxed_some || is_boxed_field,
                false,
            ))
        }
    }
}

/// The value of the `i64` expression `e` when the array it reads has `len` elements: an integer
/// literal, a local that `offsets` holds, `xs.len()`, and `+`, `-` and `%` of these. `None` for
/// any other expression, and for a division by zero.
fn bound_value(e: &ast::Expr, len: usize, offsets: &FxHashMap<String, Vec<i128>>) -> Option<i128> {
    match &e.kind {
        ast::ExprKind::Int {
            magnitude,
            negative,
            ..
        } => ast::signed_int(*magnitude, *negative),
        ast::ExprKind::Name(name) => offsets.get(name.as_str())?.get(len).copied(),
        ast::ExprKind::MethodCall {
            method,
            args,
            safe: false,
            ..
        } if method.name.as_str() == "len" && args.is_empty() => i128::try_from(len).ok(),
        ast::ExprKind::Binary { op, lhs, rhs, .. } => {
            let (lhs, rhs) = (
                bound_value(lhs, len, offsets)?,
                bound_value(rhs, len, offsets)?,
            );
            match op {
                ast::BinaryOp::Add => Some(lhs + rhs),
                ast::BinaryOp::Sub => Some(lhs - rhs),
                ast::BinaryOp::Rem => lhs.checked_rem(rhs),
                _ => None,
            }
        }
        _ => None,
    }
}

/// What the code of the generated programs reaches between them, which no variant shows: without
/// one, a capability of the generator is off.
const REACH: &[&str] = &[
    "reach: a type alias takes a parameter",
    "reach: a type is written as an alias",
    "reach: a type is written as a generic alias",
    "reach: an object is built through an alias",
    "reach: a variant is named through an alias",
    "reach: a parameter other than `depth` is read",
    "reach: `main` calls a function at a depth of 1 or more",
    "reach: a function calls itself",
    "reach: a `unit?` function ends in a `unit` value",
    "reach: a loop runs its body",
    "reach: a string literal holds an escape",
    "reach: an `if` statement jumps in every branch",
    "reach: a `for` over an array runs its body",
    "reach: a `while let` takes its `Some` branch",
    "reach: a `while let` walks an enum chain",
    "reach: an index is in bounds",
    "reach: a guard keeps an index of a field in bounds",
    "reach: a field of a struct is written at depth 2",
    "reach: a field of a struct is written at depth 3",
    "reach: a `mut` argument names an element of an array field",
    "reach: a `mut` argument names an element of an array field at depth 2",
    "reach: a `mut` argument through a box",
    "reach: a `mut` argument names an element of an element",
    "reach: a box of a struct holds a value",
    "reach: an index is meant to panic",
    "reach: an index reads a local",
    "reach: an index reads an immutable local",
    "reach: an index reads an array literal in bounds",
    "reach: a plain `=` to a local that is not an array",
    "reach: `==` or `!=` compares with `None`",
    "reach: a `+=` adds chars to a string local",
    "reach: a compound assignment targets a field",
    "reach: a variant is built with labeled fields",
    "reach: a variant is built with positional fields",
    "reach: `f64` arithmetic or `op=` takes a right operand that is not a literal",
    "reach: `i64` arithmetic or `op=` takes a right operand that is not a literal",
    "reach: `i64` or `u8` arithmetic takes a left operand that is not a literal",
    "reach: a `loop` is a statement",
    "reach: a `loop` gives a value",
    "reach: a `while` has a loop label",
    "reach: a `while let` has a loop label",
    "reach: a `for` has a loop label",
    "reach: a `loop` has a loop label",
    "reach: a `break` names a loop label",
    "reach: a `continue` names a loop label",
    "reach: a labeled `break` gives a value",
    "reach: a labeled jump leaves an inner loop",
    "reach: `break l -1` is a label and `-1`",
    "reach: `break x -1` is `x - 1`",
    "reach: a generic function is called with written type arguments",
    "reach: a generic function is called with inferred type arguments",
    "reach: a generic function calls a generic function",
    "reach: a generic function matches a generic enum",
    "reach: a generic variant is built with inferred type arguments",
    "reach: a generic type is a type argument",
    "reach: an optional is a type argument",
    "reach: a call with no arguments takes an `any` type argument from its context",
    "reach: a type has one `?` layer",
    "reach: a type has two or more `?` layers",
    "reach: `??` on an optional of an optional",
    "reach: `Some` builds an optional",
    "reach: a type is spelled `Option<..>`",
    "reach: `Option.None` or `Option<..>.None`",
    "reach: a variant, literal or range pattern stands at an optional position",
    "reach: a binding or `_` covers a whole optional in a `match` arm",
    "reach: a `match` on an optional of an optional",
    "reach: `Ok` builds a `Result`",
    "reach: `Err` builds a `Result`",
    "reach: a `match` on a `Result`",
    "reach: `?` on a `Result`",
    "reach: `?` on an optional",
    "reach: `??` on a `Result`",
    "reach: `?? fail`",
    "let-else on Result",
    "reach: `main` returns a failure",
    "reach: a `char?` is stored",
    "reach: a `bool?` is stored",
    "reach: an optional of an enum is stored",
    "reach: an optional of an optional of `char` or `bool` is stored",
    "reach: an `Option`-shaped enum has a niche",
    "reach: an `Option`-shaped enum holds itself",
    "reach: an interface inherits another",
    "reach: an interface requirement names `Self`",
    "reach: an enum method names `Self`",
    "reach: a struct method names `Self`",
    "reach: a conformance is in a declaration list",
    "reach: a conformance is an `extend` block",
    "reach: a bound lists two interfaces with `&`",
    "reach: a call goes through an inherited bound",
    "reach: a generic `extend` block is called",
    "reach: a conditional conformance holds through a bound",
    "reach: an `extend` block extends one instantiation",
    "reach: a generic interface has two conformances on one type",
    "reach: an expected type picks a conformance",
    "reach: a bound has interface arguments",
    "reach: an associated type has a bound",
    "reach: an associated type's choice is counted",
    "reach: a declaration names a generated conformance",
    "reach: a struct gets `Display` through a `to_string` method",
    "reach: a bound names a language interface",
    "reach: a bounded type parameter is named bare, then inside other types",
    "reach: an operator runs on a bounded type parameter",
    "reach: one function prints and compares a type parameter",
    "reach: an operator calls a written `eq` or `less`",
    "reach: an `==` or `print` runs a written method inside a value",
    "reach: an `==` or `print` on a compound value runs no written method",
    "reach: `print` writes a compound value",
    "reach: `print` runs a written `to_string` inside a value",
    "reach: an interpolation writes a compound part",
    "reach: a `#` part of a type parameter keeps its row",
    "reach: a `#` part of a compound type keeps its row",
    "reach: a `#` part is an array",
    "reach: a `#` part is an enum value",
    "reach: a `#` part holds an optional",
    "reach: `to_string` runs on a generated `Display`",
    "reach: a top-level optional is printed",
    "reach: a top-level optional is interpolated",
    "reach: an optional is printed through `.to_string()`",
    "reach: `dbg` may run a written `to_string`",
    "reach: `dbg` writes a value that runs no written method",
    "reach: a `push` appends to an array",
    "reach: a range index of an array lowers to a slice",
    "reach: an array or a string placed in another value lowers to a trim",
    "reach: a range is in bounds",
    "reach: `?.push` follows an index",
    "reach: an assignment goes through `?.`",
    "reach: a `mut self` method on a struct",
    "reach: a `mut self` method on an enum",
    "reach: a `mut self` call on a local, a field, an element and an element of a field",
    "reach: a `mut self` requirement met by `mut self` and by plain `self`",
    "reach: a `mut self` call through a bound",
    "reach: a `mut self` call with a `mut` argument",
    "reach: a `mut self` call through `any`",
    "reach: a shared `any` value takes a `mut self` call",
    "reach: a write through `?.` on a struct",
    "reach: a write through `?.` on a boxed optional",
    "reach: a compound write through `?.` on a struct",
    "reach: a compound write through `?.` on a boxed optional",
    "reach: a `mut self` call through `?.` on a struct",
    "reach: a `mut self` call through `?.` on a boxed optional",
    "reach: a `mut self` call through `?.` on `(any K)?`",
    "reach: a move-only struct conforms to NoCopy",
    "reach: a move expression moves a local and a field",
    "reach: a move parameter and a move self method consume a value",
    "reach: a move-only array uses pop and is_empty",
    "reach: a move-only read binding uses if let, for, let else and match",
    "reach: a move-only value swaps through exchange",
    "reach: a move-only value crosses a dynamic call",
    "reach: a move-only value moves inside a branch and reassigns in a loop",
    "reach: compound &=",
    "reach: compound |=",
    "reach: compound ^=",
    "reach: compound <<=",
    "reach: compound >>=",
];

/// The keys that the forms of `Gen::gap_forms` mark. `Generated::plain` leaves the forms out, so
/// the universe has no `GAP_RULES` key. The nightly reads the seeds `0..FUZZ_SEEDS` and no others,
/// so `generated_programs_should_reach_each_gap_rule` reads the `program` of those.
const WIDENS: &str = "reach: a `break` value converts to the type of its loop's join, and no nested `break` targets that loop";
const CROSSES: &str =
    "reach: the walk that puts back the `break` values of a loop crosses a nested loop";
const OWN_PUSH: &str = "reach: a `.push` reads a place of a type that is no array";
const PUSHED_VALUE: &str = "reach: the checker runs `pushed_value`";

const OPEN_NONE_LET: &str = "reach: an untyped `let` holds `None`";
const OPEN_ARRAY_LET: &str = "reach: an untyped `let` holds `[]` or a `None` fill";
const OPEN_INT_LET: &str =
    "reach: an untyped `let` holds an integer literal until a `u8` required-type use";
const OPEN_JOIN_IF: &str = "reach: an untyped `let` joins in an `if` branch";
const OPEN_JOIN_MATCH: &str = "reach: an untyped `let` joins in a `match` arm";
const OPEN_JOIN_ARRAY: &str = "reach: an untyped `let` joins in an array literal";
const OPEN_JOIN_BREAK: &str = "reach: an untyped `let` joins across loop `break` values";
const OPEN_JOIN_COALESCE: &str = "reach: an untyped `let` joins on the left of `??`";
const OPEN_JOIN_BINARY: &str = "reach: an untyped `let` joins as a binary operand";
const OPEN_JOIN_CALL: &str = "reach: an untyped `let` joins in a generic call";
const OPEN_DEPENDENT_IF: &str =
    "reach: an `if` branch settles an open `let` whose element is read in the other branch";
const OPEN_WRITE_ASSIGN: &str = "reach: an untyped `let` settles at an assignment";
const OPEN_WRITE_ELEMENT: &str = "reach: an untyped `let` settles at an element write";
const OPEN_WRITE_PUSH: &str = "reach: an untyped `let` settles at a `push`";
const OPEN_WRITE_FIELD: &str = "reach: an untyped `let` settles at a field write";
const OPEN_MATCH_LITERAL: &str = "reach: an untyped `let` settles at a literal `match` pattern";
const OPEN_MATCH_VARIANT: &str =
    "reach: an untyped `let` settles at a qualified variant `match` pattern";
const OPEN_MATCH_OR: &str = "reach: an untyped `let` settles at an or-pattern";
const OPEN_MUT_ARG: &str =
    "reach: an untyped `let` settles as a `mut` argument to a generic function";
const OPEN_RECEIVER_LEN: &str = "reach: an open array `let` calls `len` before settling";
const OPEN_RECEIVER_CONTAINS: &str = "reach: an open array `let` calls `contains`";
const OPEN_TO_ANY: &str = "reach: an open `Int` `let` converts to `any Display`";

const GAP_RULES: &[&str] = &[
    OWN_PUSH,
    PUSHED_VALUE,
    WIDENS,
    CROSSES,
    "reach: two `mut` arguments have one root local",
    "reach: two `mut` arguments on one array with run-time indexes",
    "reach: a `string` field appends to itself",
    "reach: a program gets W0006",
    "reach: a program gets W0007",
    OPEN_NONE_LET,
    OPEN_ARRAY_LET,
    OPEN_INT_LET,
    OPEN_JOIN_IF,
    OPEN_JOIN_MATCH,
    OPEN_JOIN_ARRAY,
    OPEN_JOIN_BREAK,
    OPEN_JOIN_COALESCE,
    OPEN_JOIN_BINARY,
    OPEN_JOIN_CALL,
    OPEN_DEPENDENT_IF,
    OPEN_WRITE_ASSIGN,
    OPEN_WRITE_ELEMENT,
    OPEN_WRITE_PUSH,
    OPEN_WRITE_FIELD,
    OPEN_MATCH_LITERAL,
    OPEN_MATCH_VARIANT,
    OPEN_MATCH_OR,
    OPEN_MUT_ARG,
    OPEN_RECEIVER_LEN,
    OPEN_RECEIVER_CONTAINS,
    OPEN_TO_ANY,
];

/// The points of the checker that the forms of `Gen::gap_forms` reach: functions and branches. A
/// key is `gap_key` of a point. Each is marked when the checker reached it, as `check::reached`
/// records: `answered_by_several` only when it answers true.
const GAP_POINTS: &[&str] = &[
    "Waits::lower",
    "written_interface",
    "path_method",
    "answered_by_several",
    "requirement_result",
    "Unifier::resolve_all",
    "optional_alias_path",
    "type_meets",
    "assoc_conforms",
    "listed_inheritance",
    "make_check keeps a conformance",
    "make_check keeps an any",
    "make_check keeps an applied type",
    "a dbg in a generic function",
    "a dbg of an enum in a generic function",
    "an any conversion in a generic function",
    "never_at for a part of a string",
    "settle_open",
    "open_any",
    "own_params",
    "unknown_param",
    "put_back",
    "assoc_entry_matches",
    "resolve_deferred_self_entry",
    "Makes::some",
    "Table::closed_int",
    "Checker::emit_unused",
    "finish_deferred_formats",
    "finish_deferred_ops",
    "unify_unit_return",
    "function_field",
];

/// The joins that `Gen::gap_forms` writes in both orders of their members, each with how to find
/// it in the text of a program. The join-order check swaps the members of the joins of a program.
/// The generator writes these in both orders itself, so a swap that misses them still checks each
/// order. A struct or an enum makes the values, never a class.
const JOIN_ORDERS: &[(&str, Holds)] = &[
    (
        "join: a literal beside a typed value, in each order",
        |text| {
            text.contains("if gap_on { gap_byte } else { 1 }")
                && text.contains("if gap_on { 1 } else { gap_byte }")
        },
    ),
    (
        "join: a literal beside a generic call, in each order",
        |text| {
            text.contains("if gap_on { 1 } else { gap_id(gap_byte) }")
                && text.contains("if gap_on { gap_id(gap_byte) } else { 1 }")
        },
    ),
    (
        "join: an `any` beside the optional of a type that conforms, in each order",
        |text| {
            text.contains("[gap_eye, Some(GapOwl(v: 2))]")
                && text.contains("[Some(GapOwl(v: 3)), gap_eye]")
        },
    ),
    (
        "join: the arms of a `match` of an optional and an `any`, in each order",
        |text| text.contains("let gap_none = match") && text.contains("let gap_none_back = match"),
    ),
    (
        "join: nested `if` of optionals and an `any`, in each order",
        |text| text.contains("let gap_kept = if") && text.contains("let gap_kept_back = if"),
    ),
    (
        "join: a loop of two objects beside an `any`, in each order",
        |text| text.contains("let gap_looped = if") && text.contains("let gap_looped_back = if"),
    ),
    (
        "join: a branch of an array of two objects beside an array of `any`, in each order",
        |text| text.contains("let gap_hinted = if") && text.contains("let gap_hinted_back = if"),
    ),
    (
        "join: array elements beside an `any`, in each order",
        |text| text.contains("let gap_beside = [") && text.contains("let gap_beside_back = ["),
    ),
];

/// The key that marks `point` of `GAP_POINTS`.
fn gap_key(point: &str) -> String {
    format!("reach: the checker reaches `{point}`")
}

/// The forms of `let ... else` and of a jump after `??`, which no variant shows.
const JUMPS: &[&str] = &[
    "let-else on Optional",
    "let-else on Enum",
    "let-else block return",
    "let-else block break",
    "let-else block continue",
    "let-else block panic",
    "let-else block if",
    "let-else mut",
    "let-else alternatives bind",
    "?? return",
    "?? break",
    "?? continue",
    "?? labelled jump",
];

/// The local that `operand` reads whole: the one place where its type is known here.
fn whole_local(operand: &crate::mir::Operand) -> Option<crate::mir::LocalId> {
    match operand {
        crate::mir::Operand::Use(l) => Some(*l),
        crate::mir::Operand::Read(place) if place.projections.is_empty() => Some(place.local),
        _ => None,
    }
}

/// Whether `ty` is an array, an optional, an enum or a class: a type whose value `print` writes
/// through a helper.
fn is_compound(ty: Type) -> bool {
    matches!(
        ty.kind(),
        TypeKind::Array(_) | TypeKind::Optional(_) | TypeKind::Enum(..)
    )
}

/// Whether the body of a function of `text` whose name starts with one of `names` holds a marked
/// statement, `print("@d<n> ...")`: a call of a requirement that prints its result.
fn marks_in(text: &str, names: &[&str]) -> bool {
    text.split("\nfn ")
        .skip(1)
        .filter(|function| names.iter().any(|name| function.starts_with(name)))
        .any(|function| function.contains("\"@d"))
}

/// Whether `s` begins with a raw multiline string prefix (`r"""` or opening-line `r#"""`).
fn is_raw_multiline_text(s: &str) -> bool {
    lexer::raw_prefix(s, 0).is_some_and(|(_, multi)| multi)
}

/// Whether any `Str` or `StrHead` token in `text` has source text matching `pred`.
fn has_string_prefix(text: &str, pred: fn(&str) -> bool) -> bool {
    let Ok(lexed) = lexer::lex(text) else {
        return false;
    };
    lexed.tokens.iter().any(|t| {
        matches!(
            t.kind,
            lexer::TokenKind::Str(_) | lexer::TokenKind::StrHead(_)
        ) && pred(lexed.source.text(t.span))
    })
}

/// Whether any `Byte` or `ByteStr` token in `text` has source text matching `pred`.
fn has_byte_token(text: &str, pred: fn(&str) -> bool) -> bool {
    let Ok(lexed) = lexer::lex(text) else {
        return false;
    };
    lexed.tokens.iter().any(|t| {
        matches!(
            t.kind,
            lexer::TokenKind::Byte(_) | lexer::TokenKind::ByteStr(_)
        ) && pred(lexed.source.text(t.span))
    })
}

/// Whether any `ByteStr` token in `text` has source text matching `pred`.
fn has_byte_string(text: &str, pred: fn(&str) -> bool) -> bool {
    let Ok(lexed) = lexer::lex(text) else {
        return false;
    };
    lexed
        .tokens
        .iter()
        .any(|t| matches!(t.kind, lexer::TokenKind::ByteStr(_)) && pred(lexed.source.text(t.span)))
}

/// Whether a program's text holds a form.
type Holds = fn(&str) -> bool;

/// The forms only a program's text shows, each with how to find it.
const TEXT: &[(&str, Holds)] = &[
    ("text: `_` between digits", |text| {
        text.as_bytes()
            .windows(3)
            .any(|w| w[0].is_ascii_digit() && w[1] == b'_' && w[2].is_ascii_digit())
    }),
    ("text: the smallest `i64`", |text| {
        text.contains("-9223372036854775808")
    }),
    ("text: `0x`", |text| text.contains("0x")),
    ("text: a `0x` of more than three digits", |text| {
        text.split("0x")
            .skip(1)
            .any(|rest| rest.bytes().take_while(u8::is_ascii_hexdigit).count() > 3)
    }),
    (
        "text: a call of a requirement prints its result in `via` or `both`",
        |text| marks_in(text, &["via", "both"]),
    ),
    (
        "text: a call of a requirement prints its result in `pick`",
        |text| marks_in(text, &["pick"]),
    ),
    (
        "text: a result `T` picked by its expected type is printed",
        |text| {
            text.lines().any(|line| {
                let line = line.trim_start();
                line.strip_prefix("let d")
                    .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
            })
        },
    ),
    ("text: `0b`", |text| text.contains("0b")),
    ("text: `0o`", |text| text.contains("0o")),
    ("text: `\\u{...}`", |text| text.contains("\\u{")),
    ("text: r\"...\"", |text| {
        has_string_prefix(text, |s| s.starts_with("r\"") && !is_raw_multiline_text(s))
    }),
    ("text: r#\"...\"#", |text| {
        has_string_prefix(text, |s| s.starts_with("r#") && !is_raw_multiline_text(s))
    }),
    ("text: \"\"\"...\"\"\"", |text| {
        has_string_prefix(text, |s| s.starts_with("\"\"\""))
    }),
    ("text: r\"\"\"...\"\"\"", |text| {
        has_string_prefix(text, is_raw_multiline_text)
    }),
    ("text: \\xHH", |text| {
        has_byte_token(text, |s| !s.starts_with("br") && s.contains("\\x"))
    }),
    ("text: br\"...\"", |text| {
        has_byte_string(text, |s| s.starts_with("br"))
    }),
    (
        "text: a format spec with align, width and precision",
        |text| {
            text.split(':').skip(1).any(|spec| {
                let mut chars = spec.chars();
                matches!(chars.next(), Some('<' | '>' | '^')) && {
                    let rest: String = chars.collect();
                    let (width, precision) = rest.split_once('.').unwrap_or(("", ""));
                    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
                    digits(width) && precision.split_once('}').is_some_and(|(p, _)| digits(p))
                }
            })
        },
    ),
];

/// Fixed byte strings from a seeded splitmix64.
pub(crate) fn seeds() -> impl Iterator<Item = Vec<u8>> {
    (0..SEEDS).map(seed)
}

/// Reads the seeds from 0 in order, and gives each to `visit`, which tells whether the existence
/// part of the test holds now ("some seed holds X"). It reads at least `least` seeds, so that
/// each for-all part of the test reads the seeds that it needs. After those it goes on only while
/// the existence part does not hold, and stops at `max(least, SEARCH_SEEDS)`. It tells whether
/// the existence part holds.
pub(crate) fn search_seeds(least: u64, mut visit: impl FnMut(u64) -> bool) -> bool {
    let mut holds = false;
    for n in 0..least.max(SEARCH_SEEDS) {
        holds = visit(n);
        if holds && n + 1 >= least {
            break;
        }
    }
    holds
}

/// The data of seed `n`.
pub(crate) fn seed(n: u64) -> Vec<u8> {
    let mut state = n;
    (0..SEED_LEN / 8)
        .flat_map(|_| splitmix64(&mut state).to_le_bytes())
        .collect()
}

fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// The program's syntax tree and typed tree, after asserting it checks without an error. The
/// typed tree is the checker's, before `mono`, so it holds the generic declarations with their
/// type parameters (`types::TypeKind::Param`).
fn checked(source: &str) -> (ast::Program, tir::Program) {
    let (ast, tir, _) = checked_with_codes(source);
    (ast, tir)
}

/// `checked`, and the codes of the diagnostics of the program, which it allows to be warnings.
fn checked_with_codes(source: &str) -> (ast::Program, tir::Program, Vec<String>) {
    let (program, diagnostics) = crate::front_end::checked(source);
    // An unused loop label would be a label no rule meant to write. Every generated function
    // returns and every generated loop ends, so W0010 and W0011 may not appear.
    let unread = super::unread_struct_fields(source, &diagnostics);
    let errors: Vec<String> = diagnostics
        .iter()
        .filter(|d| {
            d.severity() == Severity::Error
                || matches!(d.code().as_str(), "W0008" | "W0010" | "W0011")
                || unread.iter().any(|u| std::ptr::eq(*u, *d))
        })
        .map(|d| {
            let before = &source[..d.span().start()];
            let line = 1 + before.matches('\n').count();
            let column = 1 + before.len() - before.rfind('\n').map_or(0, |at| at + 1);
            format!("{} at {line}:{column}", d.code().as_str())
        })
        .collect();
    let program = program.filter(|_| errors.is_empty()).unwrap_or_else(|| {
        let mut numbered = String::new();
        for (i, line) in source.lines().enumerate() {
            writeln!(numbered, "{:>4} {line}", i + 1)
                .expect("writing to a `String` should succeed");
        }
        panic!("a generated program fails to check: {errors:?}\n{numbered}")
    });
    let lexed = lexer::lex(source).expect("a program that checks should lex");
    let codes = (diagnostics.iter())
        .map(|d| d.code().as_str().to_string())
        .collect();
    (parser::parse(lexed, false).program, program, codes)
}

/// The syntax tree of a program, which the other tests have checked: a test that reads only
/// the tree does not check the program again.
fn parsed(source: &str) -> ast::Program {
    let lexed = lexer::lex(source).expect("a generated program should lex");
    parser::parse(lexed, false).program
}

/// Everything the generated programs should hold between them.
#[expect(
    clippy::too_many_lines,
    reason = "lists every coverage key family in one place"
)]
fn universe() -> FxHashSet<String> {
    let mut universe = FxHashSet::default();
    for (module, source) in [
        ("ast", include_str!("../ast.rs")),
        ("tir", include_str!("../tir.rs")),
        ("types", include_str!("../types.rs")),
    ] {
        let file = syn::parse_file(source).expect("the module should parse");
        for item in &file.items {
            if let syn::Item::Enum(e) = item {
                for variant in &e.variants {
                    universe.insert(format!("{module}::{}::{}", e.ident, variant.ident));
                }
            }
        }
    }
    for num in NumberType::ACTIVE {
        let key = match num {
            NumberType::Int(int) => format!("types::TypeKind::Int({})", int.name()),
            NumberType::Float(float) => format!("types::TypeKind::Float({})", float.name()),
        };
        universe.insert(key);
    }
    let ast = syn::parse_file(include_str!("../ast.rs")).expect("ast.rs should parse");
    for item in &ast.items {
        match item {
            syn::Item::Struct(s) => bool_fields(&s.ident.to_string(), &s.fields, &mut universe),
            syn::Item::Enum(e) => {
                for variant in &e.variants {
                    let owner = format!("{}::{}", e.ident, variant.ident);
                    bool_fields(&owner, &variant.fields, &mut universe);
                }
            }
            _ => {}
        }
    }
    let number =
        syn::parse_file(include_str!("../check/number.rs")).expect("number.rs should parse");
    for row in const_rows(&number, "METHODS") {
        match row.get(1).map(String::as_str) {
            Some("Float") => {
                universe.insert(format!("tir::MathOp::{} on F32", row[0]));
                universe.insert(format!("tir::MathOp::{} on F64", row[0]));
            }
            Some("AnyInt") => {
                for num in NumberType::ACTIVE {
                    if let NumberType::Int(int) = num {
                        universe.insert(format!(
                            "tir::MathOp::{} on {}",
                            row[0],
                            kind_name(int.ty())
                        ));
                    }
                }
            }
            Some("SignedInt") => {
                for num in NumberType::ACTIVE {
                    if let NumberType::Int(int) = num
                        && int.is_signed()
                    {
                        universe.insert(format!(
                            "tir::MathOp::{} on {}",
                            row[0],
                            kind_name(int.ty())
                        ));
                    }
                }
            }
            other => panic!("unexpected receiver class in METHODS: {other:?}"),
        }
    }
    for row in const_rows(&number, "STATIC_METHODS") {
        match row.get(1).map(String::as_str) {
            Some("Float") => {
                universe.insert(format!("tir::MathOp::{} on F32", row[0]));
                universe.insert(format!("tir::MathOp::{} on F64", row[0]));
            }
            other => panic!("unexpected receiver class in STATIC_METHODS: {other:?}"),
        }
    }
    for num in NumberType::ACTIVE {
        universe.insert(format!(
            "tir::ExprKind::FromBytes on {}",
            kind_name(num.ty())
        ));
    }
    for num in NumberType::ACTIVE {
        if let NumberType::Int(int) = num
            && int.is_signed()
        {
            let kind = kind_name(int.ty());
            universe.insert(format!("tir::BinaryOp::ShrZero on {kind}"));
            universe.insert(format!("tir::BinaryOp::ShrZeroUnchecked on {kind}"));
        }
    }
    // The prelude's methods of a built-in type, as the typed tree names them.
    for item in &prelude_program(PRELUDE_SOURCE).program.items {
        if let ast::Item::Extend(extend) = item {
            for method in &extend.methods {
                universe.insert(format!(
                    "prelude method {}.{}",
                    extend.target, method.name.name
                ));
            }
        }
    }
    for num in NumberType::ACTIVE {
        match num {
            NumberType::Int(int) => {
                let name = int.name();
                universe.insert(format!("{name}.min"));
                universe.insert(format!("{name}.max"));
                universe.insert(format!("typed literal {name}"));
                universe.insert(format!("wrapping conversion {name}"));
            }
            NumberType::Float(FloatType::F32) => {
                universe.insert("typed literal f32".to_string());
            }
            NumberType::Float(FloatType::F64) => {}
        }
    }
    for row in const_rows(&number, "CONSTANTS") {
        universe.insert(format!("f32.{}", row[0]));
        universe.insert(format!("f64.{}", row[0]));
    }
    let prelude =
        syn::parse_file(include_str!("../check/prelude.rs")).expect("prelude.rs should parse");
    for row in const_rows(&prelude, "PRELUDE") {
        universe.insert(format!("prelude {}", row[0]));
    }
    // The free functions of `prelude.sisu`, which the checker reserves as it does `PRELUDE`.
    let items = &prelude_program(PRELUDE_SOURCE).program.items;
    for name in prelude_function_names(items) {
        universe.insert(format!("prelude {name}"));
    }
    for (variant, receivers) in RECEIVERS {
        for receiver in *receivers {
            universe.insert(format!("{variant} on {receiver}"));
        }
    }
    for rule in crate::number::CONVERSIONS {
        universe.insert(format!(
            "tir::ExprKind::Convert from {} to {}",
            kind_name(rule.from),
            kind_name(rule.to)
        ));
    }
    for to in NumberType::ACTIVE {
        if let NumberType::Int(to_int) = to {
            universe.insert(format!(
                "tir::ExprKind::Convert from String to {}",
                kind_name(to_int.ty())
            ));
        }
    }
    for from in NumberType::ACTIVE {
        let NumberType::Int(from) = from else {
            continue;
        };
        for to in NumberType::ACTIVE {
            let NumberType::Int(to) = to else {
                continue;
            };
            if from != to {
                universe.insert(format!(
                    "tir::ExprKind::Convert wrapping from {} to {}",
                    kind_name(from.ty()),
                    kind_name(to.ty())
                ));
            }
        }
    }
    for key in REACH.iter().chain(JUMPS) {
        universe.insert(key.to_string());
    }
    for (feature, _) in TEXT {
        universe.insert(feature.to_string());
    }
    universe
}

/// `owner.field = true` and `= false` for each `bool` field of `fields`.
fn bool_fields(owner: &str, fields: &syn::Fields, universe: &mut FxHashSet<String>) {
    for field in fields {
        let is_bool = matches!(&field.ty, syn::Type::Path(p) if p.path.is_ident("bool"));
        if let (true, Some(name)) = (is_bool, &field.ident) {
            for value in [true, false] {
                universe.insert(format!("ast::{owner}.{name} = {value}"));
            }
        }
    }
}

/// The rows of the table `const name`, a tuple row as its elements and any other row as one:
/// each element is the last segment of its path, the value of its string literal, or empty
/// otherwise. `(MathOp::Abs, Receivers::F64, 0)` is `["Abs", "F64", ""]`, and `"print"` is
/// `["print"]`.
fn const_rows(file: &syn::File, name: &str) -> Vec<Vec<String>> {
    let array = file
        .items
        .iter()
        .find_map(|item| match item {
            syn::Item::Const(c) if c.ident == name => Some(&*c.expr),
            _ => None,
        })
        .unwrap_or_else(|| panic!("the file should hold `const {name}`"));
    // A table is a slice, `&[...]`, so that two branches can each add a row.
    let array = match array {
        syn::Expr::Reference(r) => &*r.expr,
        other => other,
    };
    let syn::Expr::Array(array) = array else {
        panic!("`{name}` should be an array literal");
    };
    let text = |e: &syn::Expr| match e {
        syn::Expr::Path(p) => p
            .path
            .segments
            .last()
            .expect("a path should have a segment")
            .ident
            .to_string(),
        syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(s),
            ..
        }) => s.value(),
        _ => String::new(),
    };
    array
        .elems
        .iter()
        .map(|row| match row {
            syn::Expr::Tuple(t) => t.elems.iter().map(text).collect(),
            single => vec![text(single)],
        })
        .collect()
}

/// What the generated programs hold, where an inexact value reaches more than decision 11 lets
/// it, and which loops are not bounded as decision 5 has them.
#[derive(Default)]
struct Walk {
    seen: FxHashSet<String>,
    leaks: Vec<String>,
    unbounded: Vec<String>,
    /// Indexes neither in bounds nor the one meant to panic, `[e][1]` (decision 3).
    out_of_bounds: Vec<String>,
    /// The guards `p.len() > k` of the `if`s around the point being walked, as the text of the
    /// place `p` and `k`: an index of `p` up to `k` is in bounds there.
    guarded: Vec<(String, i128)>,
    /// The functions of the program being walked.
    funcs: FxHashSet<String>,
    /// The generic functions, classes and enums of it.
    generic_funcs: FxHashSet<String>,
    generic_classes: FxHashSet<String>,
    generic_enums: FxHashSet<String>,
    /// Parameter-bearing fields of each generic class or struct, as `(field_index, field_name)`.
    generic_param_fields: FxHashMap<String, Vec<(usize, String)>>,
    /// The type aliases of the program being walked.
    aliases: FxHashSet<String>,
    /// Whether the function being walked is generic.
    in_generic: bool,
    /// The function being walked, and its parameters.
    func: String,
    params: Vec<String>,
    /// The text of the program being walked.
    source: String,
    /// The length of each array local whose `let` writes it as a literal or a fill.
    lens: FxHashMap<String, i128>,
    /// For each `mut` parameter of the generated program: how many elements its place holds at
    /// least, which the text does not say (`Generated::mut_lens`).
    mut_lens: FxHashMap<String, u64>,
    /// The value of each `let` whose init is a sum, difference or remainder of integer literals,
    /// other such locals and `xs.len()`, for an array of 0, 1, ... `SAMPLE_LENS - 1` elements.
    offsets: FxHashMap<String, Vec<i128>>,
    /// The locals a `let` without `mut` declares.
    immutable: FxHashSet<String>,
    /// Untyped `let` bindings initialized with an open value, by `(function, name)`.
    open_lets: FxHashMap<String, FxHashSet<String>>,
    /// Untyped `let` bindings initialized with an integer literal, by `(function, name)`.
    open_ints: FxHashSet<(String, String)>,
    /// Open array `let` bindings that have not yet been settled, by `(function, name)`.
    unsettled_open_arrays: FxHashSet<(String, String)>,
    /// Open parameter-bearing field names of untyped generic constructor `let`s, by `(fn, name)`.
    open_field_lets: FxHashMap<(String, String), FxHashSet<String>>,
    /// Untyped `let` bindings initialized with a generic enum variant without type arguments.
    open_enum_lets: FxHashMap<String, FxHashSet<String>>,
    /// Open array locals pushed in the taken branch of an `if true` dependent join.
    dependent_open: FxHashSet<String>,
    /// Where an index sits alone in an `if` branch after the first, as the one meant to panic.
    later: FxHashSet<usize>,
    /// Where the value of a `while let` that runs its body starts.
    some_values: FxHashSet<usize>,
    /// Where the value of a `while let` that walks an enum chain of a node or more starts.
    chains: FxHashSet<usize>,
    /// Each enum's variants, by the enum's name.
    variants: FxHashMap<String, Vec<String>>,
    /// The names of the requirements of the program being walked that take `mut self`.
    mut_requirements: FxHashSet<String>,
    /// Over the programs walked: whether a requirement that takes `mut self` is met by a method
    /// that takes `mut self`, and by one that takes plain `self`.
    mut_self_met: [bool; 2],
    /// The methods of the typed tree that take `mut self`, by `FuncId`: a method whose first
    /// parameter, `self`, can change.
    mut_self_funcs: FxHashSet<usize>,
    /// Over the programs walked: the kinds of place that the receiver of a `mut self` call was.
    mut_self_places: FxHashSet<&'static str>,
    /// The id of the prelude's `Result` in the typed tree.
    result: Option<usize>,
    /// The types each enum's payloads hold, by its id.
    payloads: Vec<Vec<Type>>,
    /// The types each struct's fields hold, by its id.
    struct_fields: Vec<Vec<Type>>,
    /// The boxed fields of each struct, by its id: the links of its cycle of structs and enums.
    struct_links: Vec<Vec<usize>>,
    /// Field and element assignments of a value that may hold a class object (decision 4).
    heap_classes: Vec<String>,
    /// Set inside the store-back of a no-argument `mut self` call on an `any` receiver. Holds that
    /// receiver's type, so only its own store-back is skipped.
    any_mut_back: Option<Type>,
    /// Where a `+=` on a name starts.
    adds: FxHashSet<usize>,
    /// Where the value of a plain `=` to a name starts.
    assigns: FxHashSet<usize>,
    /// Where the value of an interpolation part with a `#` spec starts.
    pretty_parts: FxHashSet<usize>,
    /// Whether the walk is in the target of an assignment, which writes an element, not reads it.
    writing: bool,
    /// Where an arithmetic `+ - * / %` expression outside a constant starts.
    arithmetic: FxHashSet<usize>,
    /// Where a `?` expression starts.
    tries: FxHashSet<usize>,
    /// Where a `??` expression starts.
    coalesces: FxHashSet<usize>,
    /// Where a compound assignment starts.
    compounds: FxHashSet<usize>,
    /// Whether the walk is in a constant's value.
    in_const: bool,
    /// How many right operands of `f64` arithmetic and `op=` are literals, and how many are not.
    f64_rights: [usize; 2],
    /// Blocks in a constant's value or as the place of an assignment, and blocks that end in an
    /// `if false` copy of their last expression: what decision 2's rewrites must not write.
    misplaced: Vec<String>,
    /// The literal messages of `panic` and `todo`.
    messages: Vec<String>,
    /// The loop labels of the loops around the point walked, innermost last.
    labels: Vec<Option<Symbol>>,
    /// Where each `loop` that counts down starts.
    counted: FxHashSet<usize>,
    /// The interfaces that the bounds of each type parameter of a function name, by the
    /// function's name.
    bounded: FxHashMap<String, Vec<Vec<String>>>,
    /// The interfaces of the typed tree, by `InterfaceId`.
    interface_names: Vec<String>,
    /// The bare name of each function and method in source order, with the bounds of each type
    /// parameter in scope: its owner's, then its own.
    signatures: Vec<(String, Vec<Vec<String>>)>,
    /// The bounds of the type parameters of the class, enum or block whose methods are walked.
    owner_bounds: Vec<Vec<String>>,
    /// The bounds of the type parameters of each function of the typed tree, and of the one being
    /// walked in it.
    bounds_of: Vec<Vec<Vec<String>>>,
    tir_bounds: Vec<Vec<String>>,
    /// The type parameters that the function being walked prints, and compares with `==`.
    printed_params: FxHashSet<Type>,
    compared_params: FxHashSet<Type>,
    /// The methods of the `extend` blocks over a generic type, by `FuncId`.
    generic_blocks: FxHashSet<usize>,
    /// The conformances that hold when a bound of the block does: the class or enum that the block
    /// extends and the interface it conforms to.
    conditional: FxHashSet<(String, String)>,
    /// The methods, by `FuncId`, of the conformances of a type that conforms to one interface
    /// more than once: a call of one is picked by its expected type.
    picked: FxHashSet<usize>,
    /// The functions, classes and enums of the typed tree, by id.
    function_names: Vec<String>,
    /// How many of the typed tree's functions are the source's: the prelude's follow them.
    user_funcs: usize,
    /// Raw `prelude method <owner>.<method>` key for prelude hidden `$` struct methods.
    raw_prelude_keys: Vec<Option<String>>,
    /// Prelude functions whose body contains `ExprKind::TypeName`.
    type_name_funcs: FxHashSet<usize>,
    struct_names: Vec<String>,
    enum_names: Vec<String>,
}

/// Returns the `prelude method <owner>.<method>` key for prelude `Iterable` and hidden `$`
/// iterator methods whose `Function::name` drops type bindings or uses `<iterator of ...>`.
fn raw_prelude_key(program: &tir::Program, f: &tir::Function) -> Option<String> {
    if !f.prelude {
        return None;
    }
    if f.name == "Iterable.sum" {
        return Some(format!("prelude method Iterable<Item = {}>.sum", f.ret));
    }
    if f.name == "Iterable.filter_some" {
        return Some("prelude method Iterable<Item = T?>.filter_some".to_string());
    }
    let TypeKind::Struct(id, _) = f.owner?.kind() else {
        return None;
    };
    let name = program.structs[id.0].name.as_str();
    if !name.starts_with('$') {
        return None;
    }
    let method = f.method.as_deref()?;
    let params = &f.type_params[..f.owner_params];
    if params.is_empty() {
        Some(format!("prelude method {name}.{method}"))
    } else {
        Some(format!(
            "prelude method {name}<{}>.{method}",
            params.join(", ")
        ))
    }
}

/// Whether the first parameter of `f` is a bare type parameter with a bound, and a later one names
/// it inside another type: `[T]`, `T?` or `H<T>`.
fn names_bounded_then_inside(f: &ast::Function) -> bool {
    fn bare(ty: &ast::TypeExpr, name: &str) -> bool {
        ty.optional == 0 && matches!(&ty.kind, ast::TypeKind::Name(n) if n.as_str() == name)
    }
    fn names(ty: &ast::TypeExpr, name: &str) -> bool {
        match &ty.kind {
            ast::TypeKind::Name(n) => n.as_str() == name,
            ast::TypeKind::Applied(applied) => applied.args.iter().any(|arg| names(arg, name)),
            ast::TypeKind::Array(element) | ast::TypeKind::Any(element) => names(element, name),
            ast::TypeKind::Member { base, .. } => names(base, name),
            ast::TypeKind::Result { ok, errs } => {
                names(ok, name) || errs.iter().any(|(err, _)| names(err, name))
            }
            ast::TypeKind::Function { params, ret } => {
                params.iter().any(|param| names(&param.ty, name)) || names(ret, name)
            }
            ast::TypeKind::SelfType => false,
        }
    }
    let Some((first, later)) = f.params.split_first() else {
        return false;
    };
    (f.type_params.iter())
        .filter(|p| !p.bounds.is_empty())
        .map(|p| p.name.name.as_str())
        .any(|name| {
            bare(&first.ty, name)
                && later
                    .iter()
                    .any(|p| !bare(&p.ty, name) && names(&p.ty, name))
        })
}

/// The text of the bounds of each of `params`.
fn written_bounds(params: &[ast::TypeParam]) -> Vec<Vec<String>> {
    (params.iter())
        .map(|p| p.bounds.iter().map(ToString::to_string).collect())
        .collect()
}

impl Walk {
    fn mark(&mut self, key: &str) {
        if !self.seen.contains(key) {
            self.seen.insert(key.to_string());
        }
    }

    fn program(&mut self, source: &str) {
        // The checker's own work, which the typed tree cannot tell from a form that the program
        // writes: `Some(1)` and the wrap of `1` are the same tree.
        let counters = [
            (WIDENS, &check::WIDENED_BREAKS),
            (CROSSES, &check::WRAP_LOOPS),
            (OWN_PUSH, &check::OWN_PUSH_READS),
            (PUSHED_VALUE, &check::PUSHED_VALUES),
        ];
        for (_, counter) in counters {
            counter.set(0);
        }
        check::POINTS.with_borrow_mut(FxHashSet::clear);
        RESOLVE_ALL_CALLS.set(0);
        let (ast, tir, codes) = checked_with_codes(source);
        // `conformance` cannot call `check`, so it counts and this turns the count into a point.
        if RESOLVE_ALL_CALLS.get() > 0 {
            check::reached("Unifier::resolve_all");
        }
        for point in check::POINTS.with_borrow(Clone::clone) {
            self.mark(&gap_key(point));
        }
        for (key, counter) in counters {
            if counter.get() > 0 {
                self.mark(key);
            }
        }
        source.clone_into(&mut self.source);
        self.lens.clear();
        self.offsets.clear();
        self.immutable.clear();
        self.open_lets.clear();
        self.open_ints.clear();
        self.unsettled_open_arrays.clear();
        self.open_field_lets.clear();
        self.open_enum_lets.clear();
        self.dependent_open.clear();
        self.later.clear();
        self.some_values.clear();
        self.chains.clear();
        self.adds.clear();
        self.pretty_parts.clear();
        self.assigns.clear();
        self.arithmetic.clear();
        self.tries.clear();
        self.coalesces.clear();
        self.compounds.clear();
        self.counted.clear();
        self.bounded.clear();
        self.signatures.clear();
        self.owner_bounds.clear();
        self.conditional.clear();
        self.ast(&ast);
        self.tir(&tir);
        self.built(tir);
        for (code, key) in [
            ("W0006", "reach: a program gets W0006"),
            ("W0007", "reach: a program gets W0007"),
        ] {
            if codes.iter().any(|c| c == code) {
                self.mark(key);
            }
        }
        for (feature, holds) in TEXT.iter().chain(JOIN_ORDERS) {
            if holds(source) {
                self.mark(feature);
            }
        }
    }

    /// The keys that the built mir shows: an `==`, `print` or interpolation on a
    /// compound value that may run a written method inside it, and one that cannot. The mir is
    /// that of the program `mono` instantiates, as lowering makes it: `build` sets the same flags
    /// and costs far more.
    #[expect(
        clippy::too_many_lines,
        reason = "marks every TIR variant discovered in built programs"
    )]
    fn built(&mut self, program: tir::Program) {
        let mut program =
            crate::mono::instantiate(program).unwrap_or_else(|found| panic!("{found:?}"));
        // `mono` makes the call through a table of a call on an `any` value.
        let mut exprs = Vec::new();
        for function in &program.functions {
            exprs.clear();
            function.body.exprs(&mut exprs);
            if exprs
                .iter()
                .any(|e| matches!(e.kind, tir::ExprKind::DynCall { .. }))
            {
                self.mark("tir::ExprKind::DynCall");
            }
            for e in &exprs {
                if let tir::ExprKind::DynCall { modes, .. } = &e.kind {
                    for mode in modes {
                        match mode {
                            tir::DynArgMode::Owned => self.mark("tir::DynArgMode::Owned"),
                            tir::DynArgMode::MoveOnlyRead => {
                                self.mark("tir::DynArgMode::MoveOnlyRead");
                            }
                            tir::DynArgMode::Mut => self.mark("tir::DynArgMode::Mut"),
                        }
                    }
                }
                if let tir::ExprKind::MutCall { muts, .. } = &e.kind {
                    for m in muts {
                        match m.mode {
                            tir::MutArgMode::CopyIn => self.mark("tir::MutArgMode::CopyIn"),
                            tir::MutArgMode::Take => self.mark("tir::MutArgMode::Take"),
                            tir::MutArgMode::Plain => self.mark("tir::MutArgMode::Plain"),
                        }
                    }
                }
            }
            if exprs.iter().any(|e| {
                matches!(
                    &e.kind,
                    tir::ExprKind::DynCall { modes, .. }
                        if modes.first() == Some(&tir::DynArgMode::Mut)
                )
            }) {
                self.mark("reach: a `mut self` call through `any`");
            }
            if exprs.iter().any(|e| {
                matches!(
                    &e.kind,
                    tir::ExprKind::DynCall { modes, .. }
                        if modes.contains(&tir::DynArgMode::MoveOnlyRead)
                )
            }) {
                self.mark("reach: a move-only value crosses a dynamic call");
            }
            if has_shared_any_mut_call(function) {
                self.mark("reach: a shared `any` value takes a `mut self` call");
            }
        }
        drop(exprs);
        self.mark_move_only(&mut program);
        for function in &mut program.functions {
            self.mark_safe_chains(&program.structs, function);
        }
        let mir = crate::mir::lowered(&program);
        for function in &mir.functions {
            for block in &function.blocks {
                for stmt in &block.stmts {
                    if matches!(stmt, crate::mir::Statement::Push { .. }) {
                        self.mark("reach: a `push` appends to an array");
                    }
                    let crate::mir::Statement::Assign { value, .. } = stmt else {
                        continue;
                    };
                    let (operands, calls, printed) = match value {
                        crate::mir::Rvalue::Slice { .. } => {
                            self.mark("reach: a range index of an array lowers to a slice");
                            continue;
                        }
                        crate::mir::Rvalue::Trim(_) => {
                            self.mark(
                                "reach: an array or a string placed in another value lowers to a trim",
                            );
                            continue;
                        }
                        crate::mir::Rvalue::Equal { lhs, calls, .. } => {
                            (std::slice::from_ref(lhs), *calls, false)
                        }
                        crate::mir::Rvalue::Print { operand, calls, .. } => {
                            (std::slice::from_ref(operand), *calls, true)
                        }
                        crate::mir::Rvalue::Interpolate { parts, calls, .. } => {
                            (&parts[..], *calls, false)
                        }
                        crate::mir::Rvalue::Dbg { calls, .. } => {
                            self.mark(if *calls {
                                "reach: `dbg` may run a written `to_string`"
                            } else {
                                "reach: `dbg` writes a value that runs no written method"
                            });
                            continue;
                        }
                        _ => continue,
                    };
                    // A whole local is all that tells the type here.
                    let compound = operands.iter().any(|operand| {
                        whole_local(operand)
                            .is_some_and(|local| is_compound(function.locals[local.0].ty))
                    });
                    if calls {
                        self.mark("reach: an `==` or `print` runs a written method inside a value");
                        if printed {
                            self.mark("reach: `print` runs a written `to_string` inside a value");
                        }
                    } else if compound {
                        self.mark(
                            "reach: an `==` or `print` on a compound value runs no written method",
                        );
                    }
                }
            }
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one list or arm per kind of item and of broken item"
    )]
    fn ast(&mut self, program: &ast::Program) {
        self.mut_requirements = (program.items.iter())
            .filter_map(|item| match item {
                ast::Item::Interface(interface) => Some(interface),
                _ => None,
            })
            .flat_map(|interface| &interface.methods)
            .filter(|requirement| requirement.mut_self.is_some())
            .map(|requirement| requirement.name.name.as_str().to_string())
            .collect();
        self.funcs = program
            .items
            .iter()
            .filter_map(|item| match item {
                ast::Item::Function(f) => Some(f.name.name.as_str().to_string()),
                ast::Item::Struct(_)
                | ast::Item::Enum(_)
                | ast::Item::Const(_)
                | ast::Item::Alias(_)
                | ast::Item::Interface(_)
                | ast::Item::Extend(_) => None,
            })
            .collect();
        self.generic_funcs = generic_names(program, |item| match item {
            ast::Item::Function(f) => Some((&f.name, &f.type_params)),
            ast::Item::Struct(_)
            | ast::Item::Enum(_)
            | ast::Item::Const(_)
            | ast::Item::Alias(_)
            | ast::Item::Interface(_)
            | ast::Item::Extend(_) => None,
        });
        self.generic_classes = generic_names(program, |item| match item {
            ast::Item::Struct(s) => Some((&s.name, &s.type_params)),
            ast::Item::Function(_)
            | ast::Item::Enum(_)
            | ast::Item::Const(_)
            | ast::Item::Alias(_)
            | ast::Item::Interface(_)
            | ast::Item::Extend(_) => None,
        });
        self.generic_enums = generic_names(program, |item| match item {
            ast::Item::Enum(e) => Some((&e.name, &e.type_params)),
            ast::Item::Function(_)
            | ast::Item::Struct(_)
            | ast::Item::Const(_)
            | ast::Item::Alias(_)
            | ast::Item::Interface(_)
            | ast::Item::Extend(_) => None,
        });
        self.generic_param_fields = generic_param_fields(program);
        self.aliases = alias_names(program);
        self.variants = program
            .items
            .iter()
            .filter_map(|item| match item {
                ast::Item::Enum(e) => Some((
                    e.name.name.as_str().to_string(),
                    e.variants
                        .iter()
                        .map(|v| v.name.name.as_str().to_string())
                        .collect(),
                )),
                ast::Item::Function(_)
                | ast::Item::Struct(_)
                | ast::Item::Const(_)
                | ast::Item::Alias(_)
                | ast::Item::Interface(_)
                | ast::Item::Extend(_) => None,
            })
            .collect();
        // An alias of an enum builds the enum's variants.
        for item in &program.items {
            if let ast::Item::Alias(alias) = item
                && alias.params.is_empty()
                && let ast::TypeKind::Name(target) = alias.ty.kind
                && let Some(variants) = self.variants.get(target.as_str()).cloned()
            {
                self.variants
                    .insert(alias.name.name.as_str().to_string(), variants);
            }
        }
        for broken in &program.broken {
            self.mark(match broken.kind {
                ast::BrokenKind::Function => "ast::BrokenKind::Function",
                ast::BrokenKind::Struct => "ast::BrokenKind::Struct",
                ast::BrokenKind::Enum => "ast::BrokenKind::Enum",
                ast::BrokenKind::Constant => "ast::BrokenKind::Constant",
                ast::BrokenKind::Alias => "ast::BrokenKind::Alias",
                ast::BrokenKind::Interface => "ast::BrokenKind::Interface",
                ast::BrokenKind::Extend => "ast::BrokenKind::Extend",
            });
            self.mark(if broken.has_test {
                "ast::Broken.has_test = true"
            } else {
                "ast::Broken.has_test = false"
            });
        }
        for item in &program.items {
            match item {
                ast::Item::Function(f) => {
                    self.mark("ast::Item::Function");
                    if f.name.name.as_str() == "main"
                        && f.ret
                            .as_ref()
                            .is_some_and(|ret| matches!(ret.kind, ast::TypeKind::Result { .. }))
                    {
                        self.mark("reach: `main` returns a failure");
                    }
                    self.ast_function(f);
                    self.note_bounds(f);
                }
                ast::Item::Struct(s) => self.ast_struct(s),
                ast::Item::Interface(interface) => self.ast_interface(interface),
                ast::Item::Extend(extend) => self.ast_extend(extend),
                ast::Item::Enum(e) => self.ast_enum(e),
                ast::Item::Alias(alias) => {
                    self.mark("ast::Item::Alias");
                    if !alias.params.is_empty() {
                        self.mark("reach: a type alias takes a parameter");
                    }
                    self.type_expr(&alias.ty);
                }
                ast::Item::Const(c) => {
                    self.mark("ast::Item::Const");
                    if let Some(ty) = &c.ty {
                        self.type_expr(ty);
                    }
                    self.in_const = true;
                    self.ast_expr(&c.value);
                    self.in_const = false;
                }
            }
        }
    }

    /// Marks a call of `callee`, with its type arguments left out if `inferred`, that is generic.
    fn generic_call(&mut self, callee: &str, inferred: bool) {
        if self.generic_funcs.contains(callee) {
            self.mark(if inferred {
                "reach: a generic function is called with inferred type arguments"
            } else {
                "reach: a generic function is called with written type arguments"
            });
            if self.in_generic {
                self.mark("reach: a generic function calls a generic function");
            }
        }
        if self.generic_classes.contains(callee) {
            self.mark(if inferred {
                "reach: a generic class is built with inferred type arguments"
            } else {
                "reach: a generic class is built with written type arguments"
            });
        }
    }

    /// Walks the bounds, target and methods of `extend`.
    fn ast_extend(&mut self, extend: &ast::Extend) {
        self.mark("ast::Item::Extend");
        self.bounds(&extend.type_params);
        self.type_expr(&extend.target);
        if extend.type_params.is_empty() && matches!(extend.target.kind, ast::TypeKind::Applied(_))
        {
            self.mark("reach: an `extend` block extends one instantiation");
        }
        if let Some(interface) = &extend.interface {
            // Marked where a call meets a bound with it (`meets_conditional_bound`), not here.
            if extend.type_params.iter().any(|p| !p.bounds.is_empty()) {
                let target = extend.target.to_string();
                let head = target
                    .split_once('<')
                    .map_or(target.as_str(), |(head, _)| head);
                self.conditional
                    .insert((head.to_string(), interface.to_string()));
            }
            self.mark("reach: a conformance is an `extend` block");
            self.type_expr(interface);
        }
        self.choices(&extend.assoc);
        self.owner_bounds = written_bounds(&extend.type_params);
        for f in &extend.methods {
            self.ast_function(f);
        }
        self.owner_bounds.clear();
    }

    /// Walks the bounds, payloads and methods of the enum `e`.
    fn ast_enum(&mut self, e: &ast::Enum) {
        self.mark("ast::Item::Enum");
        self.bounds(&e.type_params);
        let methods: Vec<&str> = (e.methods.iter()).map(|f| f.name.name.as_str()).collect();
        self.listed(&e.conforms, &e.assoc, (&methods, true));
        for field in e.variants.iter().flat_map(|v| v.payload.iter().flatten()) {
            self.type_expr(&field.ty);
        }
        self.owner_bounds = written_bounds(&e.type_params);
        for f in &e.methods {
            if names_self_in(f) {
                self.mark("reach: an enum method names `Self`");
            }
            if f.mut_self.is_some() {
                self.mark("reach: a `mut self` method on an enum");
            }
            self.ast_function(f);
        }
        self.owner_bounds.clear();
    }

    /// Walks the bounds and members of the struct `s`.
    fn ast_struct(&mut self, s: &ast::Struct) {
        self.mark("ast::Item::Struct");
        self.bounds(&s.type_params);
        let methods: Vec<&str> = (s.members.iter())
            .filter_map(|member| match member {
                ast::Member::Method(f) => Some(f.name.name.as_str()),
                ast::Member::Field(_) => None,
            })
            .collect();
        self.listed(&s.conforms, &s.assoc, (&methods, true));
        self.owner_bounds = written_bounds(&s.type_params);
        for member in &s.members {
            match member {
                ast::Member::Field(field) => {
                    self.mark("ast::Member::Field");
                    self.mark(&format!("ast::FieldDecl.mutable = {}", field.mutable));
                    self.type_expr(&field.ty);
                }
                ast::Member::Method(f) => {
                    self.mark("ast::Member::Method");
                    if f.name.name.as_str() == "to_string" {
                        self.mark("reach: a struct gets `Display` through a `to_string` method");
                    }
                    if names_self_in(f) {
                        self.mark("reach: a struct method names `Self`");
                    }
                    if f.mut_self.is_some() {
                        self.mark("reach: a `mut self` method on a struct");
                    }
                    self.ast_function(f);
                }
            }
        }
        self.owner_bounds.clear();
    }

    /// Walks the bounds, inherited interfaces, requirements and associated types of `interface`.
    fn ast_interface(&mut self, interface: &ast::Interface) {
        self.mark("ast::Item::Interface");
        if !interface.inherits.is_empty() {
            self.mark("reach: an interface inherits another");
        }
        self.bounds(&interface.type_params);
        for inherited in &interface.inherits {
            self.type_expr(inherited);
        }
        for bound in interface.assoc.iter().flat_map(|a| &a.bounds) {
            self.mark("reach: an associated type has a bound");
            self.type_expr(bound);
        }
        for requirement in &interface.methods {
            if (requirement.params.iter().map(|p| &p.ty))
                .chain(&requirement.ret)
                .any(names_self)
            {
                self.mark("reach: an interface requirement names `Self`");
            }
            self.bounds(&requirement.type_params);
            for param in &requirement.params {
                self.mark(&format!("ast::Param.mutable = {}", param.mode.is_mut()));
                self.mark(match param.mode {
                    ast::ParamMode::Plain => "ast::ParamMode::Plain",
                    ast::ParamMode::Mut => "ast::ParamMode::Mut",
                    ast::ParamMode::Move => "ast::ParamMode::Move",
                });
                self.type_expr(&param.ty);
            }
            if let Some(ret) = &requirement.ret {
                self.type_expr(ret);
            }
        }
    }

    /// Walks the interfaces a class or an enum lists after its name, and the associated types it
    /// chooses. `methods` are the names of its methods, and whether it is an enum: `Display`, and
    /// `Eq` of an enum, listed with no method to meet it are conformances that the compiler
    /// writes.
    fn listed(
        &mut self,
        conforms: &[ast::TypeExpr],
        assoc: &[ast::AssocChoice],
        (methods, is_enum): (&[&str], bool),
    ) {
        if !conforms.is_empty() {
            self.mark("reach: a conformance is in a declaration list");
        }
        for interface in conforms {
            let generated = match interface.to_string().as_str() {
                "Display" => !methods.contains(&"to_string"),
                "Eq" => is_enum && !methods.contains(&"eq"),
                _ => false,
            };
            if generated {
                self.mark("reach: a declaration names a generated conformance");
            }
            self.type_expr(interface);
        }
        self.choices(assoc);
    }

    /// Walks the types of the associated types a conformance chooses.
    fn choices(&mut self, assoc: &[ast::AssocChoice]) {
        for choice in assoc {
            self.type_expr(&choice.ty);
        }
    }

    /// Walks the bounds of `params`.
    fn bounds(&mut self, params: &[ast::TypeParam]) {
        if params.iter().any(|p| p.bounds.len() > 1) {
            self.mark("reach: a bound lists two interfaces with `&`");
        }
        for bound in params.iter().flat_map(|p| &p.bounds) {
            if matches!(bound.kind, ast::TypeKind::Applied(_)) {
                self.mark("reach: a bound has interface arguments");
            }
            if ["Display", "Eq", "Ord", "AnyObject"].contains(&bound.to_string().as_str()) {
                self.mark("reach: a bound names a language interface");
            }
            self.type_expr(bound);
        }
    }

    /// Records the bounds of the function `f`, which the typed tree finds by its name. A method is
    /// named for its type there, so it is not recorded: its bare name may be a function's.
    fn note_bounds(&mut self, f: &ast::Function) {
        let named =
            (f.type_params.iter()).map(|p| p.bounds.iter().map(ToString::to_string).collect());
        self.bounded
            .insert(f.name.name.as_str().to_string(), named.collect());
    }

    fn ast_attrs(&mut self, attrs: &[ast::Attribute]) {
        for attr in attrs {
            for arg in &attr.args {
                self.mark(match arg.value {
                    ast::AttrValue::Str(_) => "ast::AttrValue::Str",
                    ast::AttrValue::Int(_) => "ast::AttrValue::Int",
                    ast::AttrValue::Bool(_) => "ast::AttrValue::Bool",
                    ast::AttrValue::Word(_) => "ast::AttrValue::Word",
                });
            }
        }
    }

    fn ast_function(&mut self, f: &ast::Function) {
        self.ast_attrs(&f.attrs);
        if self.mut_requirements.contains(f.name.name.as_str()) {
            self.mut_self_met[usize::from(f.mut_self.is_none())] = true;
            if self.mut_self_met == [true; 2] {
                self.mark("reach: a `mut self` requirement met by `mut self` and by plain `self`");
            }
        }
        let own = written_bounds(&f.type_params);
        self.signatures.push((
            f.name.name.as_str().to_string(),
            self.owner_bounds.iter().cloned().chain(own).collect(),
        ));
        self.func = f.name.name.as_str().to_string();
        self.in_generic = !f.type_params.is_empty();
        self.bounds(&f.type_params);
        if names_bounded_then_inside(f) {
            self.mark("reach: a bounded type parameter is named bare, then inside other types");
        }
        self.params.clear();
        for param in &f.params {
            self.mark(&format!("ast::Param.mutable = {}", param.mode.is_mut()));
            self.mark(match param.mode {
                ast::ParamMode::Plain => "ast::ParamMode::Plain",
                ast::ParamMode::Mut => "ast::ParamMode::Mut",
                ast::ParamMode::Move => "ast::ParamMode::Move",
            });
            self.type_expr(&param.ty);
            self.params.push(param.name.name.as_str().to_string());
            // A `mut` array holds at least what its caller's place holds, which the generator
            // tells (`Generated::mut_lens`).
            if param.mode.is_mut()
                && let Some(&len) = self.mut_lens.get(param.name.name.as_str())
            {
                self.lens
                    .insert(param.name.name.as_str().to_string(), i128::from(len));
            }
        }
        if let Some(ret) = &f.ret {
            self.type_expr(ret);
            // As the checker reads it: the tail of the body, which is not a jump.
            let tail = match f.body.stmts.last().map(|s| &s.kind) {
                Some(ast::StmtKind::Expr(e)) if !e.is_jump() => Some(&e.kind),
                _ => None,
            };
            if ret.optional == 1
                && matches!(&ret.kind, ast::TypeKind::Name(name) if name.as_str() == "unit")
                && matches!(
                    tail,
                    Some(
                        ast::ExprKind::Block(_)
                            | ast::ExprKind::Match { .. }
                            | ast::ExprKind::If {
                                else_block: Some(_),
                                ..
                            }
                    )
                )
            {
                self.mark("reach: a `unit?` function ends in a `unit` value");
            }
        }
        self.ast_block(&f.body);
    }

    fn type_expr(&mut self, ty: &ast::TypeExpr) {
        match ty.optional {
            0 => {}
            1 => self.mark("reach: a type has one `?` layer"),
            _ => self.mark("reach: a type has two or more `?` layers"),
        }
        match &ty.kind {
            ast::TypeKind::Name(name) => {
                self.mark("ast::TypeKind::Name");
                if self.aliases.contains(name.as_str()) {
                    self.mark("reach: a type is written as an alias");
                }
            }
            ast::TypeKind::Applied(applied) => {
                self.mark("ast::TypeKind::Applied");
                if self.aliases.contains(applied.name.as_str()) {
                    self.mark("reach: a type is written as a generic alias");
                }
                if applied.name.as_str() == "Option" {
                    self.mark("reach: a type is spelled `Option<..>`");
                }
                for arg in &applied.args {
                    if matches!(arg.kind, ast::TypeKind::Applied(_)) {
                        self.mark("reach: a generic type is a type argument");
                    }
                    if arg.optional > 0 {
                        self.mark("reach: an optional is a type argument");
                    }
                    self.type_expr(arg);
                }
                for binding in &applied.bindings {
                    self.type_expr(&binding.ty);
                }
            }
            ast::TypeKind::Array(element) => {
                self.mark("ast::TypeKind::Array");
                self.type_expr(element);
            }
            ast::TypeKind::SelfType => self.mark("ast::TypeKind::SelfType"),
            ast::TypeKind::Member { base, .. } => {
                self.mark("ast::TypeKind::Member");
                self.type_expr(base);
            }
            ast::TypeKind::Any(interface) => {
                self.mark("ast::TypeKind::Any");
                self.type_expr(interface);
            }
            ast::TypeKind::Function { params, ret } => {
                self.mark("ast::TypeKind::Function");
                for param in params {
                    self.type_expr(&param.ty);
                }
                self.type_expr(ret);
            }
            ast::TypeKind::Result { ok, errs } => {
                self.mark("ast::TypeKind::Result");
                self.type_expr(ok);
                for (err, _) in errs {
                    self.type_expr(err);
                }
            }
        }
    }

    fn ast_block(&mut self, block: &ast::Block) {
        if let [.., last, dead] = &block.stmts[..]
            && let ast::StmtKind::Expr(e) = &dead.kind
            && let ast::ExprKind::If {
                clauses,
                then_block,
                else_block: None,
            } = &e.kind
            && let [ast::CondClause::Cond(cond)] = clauses.as_slice()
            && matches!(cond.kind, ast::ExprKind::Bool(false))
            && let [copy] = &then_block.stmts[..]
            && copy.to_string() == last.to_string()
        {
            self.misplaced.push(format!(
                "an `if false` after a block's last statement: {dead}"
            ));
        }
        for (i, stmt) in block.stmts.iter().enumerate() {
            let before = i.checked_sub(1).map(|at| &block.stmts[at]);
            if let ast::StmtKind::While { clauses, body, .. } = &stmt.kind {
                match clauses.as_slice() {
                    [ast::CondClause::Cond(cond)] => {
                        self.while_bound(before, cond, body);
                    }
                    [ast::CondClause::Let { pattern, value, .. }] => {
                        self.while_let_bound(before, pattern, value, body);
                    }
                    _ => {}
                }
            }
            if let ast::StmtKind::Expr(e) = &stmt.kind
                && let ast::ExprKind::Loop { body, .. } = &e.kind
            {
                self.loop_bound(before, e, body);
            }
            self.ast_stmt(stmt);
        }
    }

    /// Marks an assignment whose `target` goes through `?.`.
    fn through_optional(&mut self, target: &ast::Expr) {
        if matches!(target.kind, ast::ExprKind::Field { safe: true, .. }) {
            self.mark("reach: an assignment goes through `?.`");
        }
    }

    /// Walks the target of an assignment.
    fn target(&mut self, target: &ast::Expr) {
        if matches!(target.kind, ast::ExprKind::Block(_)) {
            self.misplaced.push(format!("a block as a place: {target}"));
        }
        self.writing = true;
        self.ast_expr(target);
        self.writing = false;
    }

    /// Notes an index alone in the branch an `else` starts: the `else` block, or the first
    /// branch of the `if` an `else if` folds into it, which that `if` does not see as later.
    fn later_branch(&mut self, else_block: &ast::Block) {
        let block = match alone(else_block).map(|e| &e.kind) {
            Some(ast::ExprKind::If { then_block, .. }) => then_block,
            Some(_) | None => else_block,
        };
        if let Some(e) = alone(block)
            && matches!(e.kind, ast::ExprKind::Index { .. })
        {
            self.later.insert(e.span.start());
        }
    }

    /// Marks the `Some` reach of a `while let` whose value `(if c { e } else { None })` the
    /// checker gives as a wrapped `e`: a `T`, so its first run is a `Some`; and the reach of one
    /// that walks an enum chain, which the checker lowers to a `match`.
    fn some_value(&mut self, scrutinee: &tir::Expr) {
        if self.chains.contains(&scrutinee.span.start()) {
            self.mark("reach: a `while let` walks an enum chain");
        }
        if self.some_values.contains(&scrutinee.span.start())
            && let tir::ExprKind::If { then_block, .. } = &scrutinee.kind
            && then_block
                .value
                .as_ref()
                .is_some_and(|value| matches!(value.kind, tir::ExprKind::Wrap(_)))
        {
            self.mark("reach: a `while let` takes its `Some` branch");
        }
    }

    /// Checks that a `while let` counts down as a `while` does, its value `(if cond { e } else
    /// { None })`, where the first run of `e` gives a `Some`, so a positive bound runs the body;
    /// or that it walks a chain, `while let V(t, ...) = c { c = t ... }` after
    /// `let mut c = E.V(E.V(... end ...), ...)`, which runs once a node.
    fn while_let_bound(
        &mut self,
        before: Option<&ast::Stmt>,
        pattern: &ast::Pattern,
        value: &ast::Expr,
        body: &ast::Block,
    ) {
        if let Some(nodes) = self.chain_bound(before, pattern, value, body) {
            if nodes > 0 {
                self.chains.insert(value.span.start());
            }
            return;
        }
        if let ast::ExprKind::If {
            clauses,
            else_block: Some(other),
            ..
        } = &value.kind
            && let [ast::CondClause::Cond(cond)] = clauses.as_slice()
            && let [none] = &other.stmts[..]
            && matches!(&none.kind, ast::StmtKind::Expr(e) if matches!(e.kind, ast::ExprKind::NoneLit))
        {
            // The TIR walk marks the reach once the checker wraps the first branch.
            if self.while_bound(before, cond, body) > 0 {
                self.some_values.insert(value.span.start());
            }
        } else if self.func == "it_total" {
            // Fixed helper in `Gen::iterators_and_extensions` bounded by `ItCount`.
        } else {
            self.unbounded
                .push(format!("a `while let` at byte {}", value.span.start()));
        }
    }

    /// Whether an enclosing guard keeps the index `index` of `base` in bounds: `at`, a literal,
    /// is up to the guard's `k`, or `index` is `n % base.len()` under any guard of `base`.
    fn guards_index(&self, base: &ast::Expr, at: Option<i128>, index: &ast::Expr) -> bool {
        let Some(place) = place_text(base) else {
            return false;
        };
        let guards = || self.guarded.iter().filter(|(guarded, _)| *guarded == place);
        if let Some(at) = at {
            return guards().any(|&(_, k)| at <= k);
        }
        let ast::ExprKind::Binary {
            op: ast::BinaryOp::Rem,
            rhs,
            ..
        } = &index.kind
        else {
            return false;
        };
        length_guard_target(rhs).is_some_and(|target| target == place)
            && guards().any(|&(_, k)| k >= 0)
    }

    /// The nodes of the chain a `while let` walks, `None` unless it walks one of at most
    /// `MAX_BOUND` that ends in another variant of the enum.
    fn chain_bound(
        &self,
        before: Option<&ast::Stmt>,
        pattern: &ast::Pattern,
        value: &ast::Expr,
        body: &ast::Block,
    ) -> Option<i128> {
        let chain = name(value)?;
        let ast::StmtKind::Let {
            mutable: Some(_),
            name: declared,
            init,
            ..
        } = &before?.kind
        else {
            return None;
        };
        let ast::PatternKind::Variant {
            name: variant,
            fields,
            ..
        } = &pattern.kind
        else {
            return None;
        };
        let ast::PatternKind::Name(rest) = &fields.first()?.kind else {
            return None;
        };
        let steps = matches!(&body.stmts.first()?.kind, ast::StmtKind::Assign { target, value }
            if name(target) == Some(chain) && name(value) == Some(rest.name.as_str()));
        let nodes = self.nodes(init, variant.name.as_str())?;
        (declared.name.as_str() == chain && steps && nodes <= i128::from(MAX_BOUND))
            .then_some(nodes)
    }

    /// How many nodes of the variant `variant` `e` nests, each in the first field of the one
    /// before, `None` unless it ends in another variant of their enum.
    fn nodes(&self, e: &ast::Expr, variant: &str) -> Option<i128> {
        let (receiver, built, next) = match &e.kind {
            ast::ExprKind::MethodCall {
                receiver,
                method,
                args,
                ..
            } => (receiver, method, args.first().map(|arg| &arg.value)),
            ast::ExprKind::Field { base, name, .. } => (base, name, None),
            _ => return None,
        };
        let receiver = enum_name(receiver)?;
        let built = built.name.as_str();
        // An alias names the enum of the chain: the program checks, so the pattern and the
        // assignment that walk the chain fit it.
        let known = self.aliases.contains(receiver)
            || self
                .variants
                .get(receiver)?
                .iter()
                .any(|variant| variant == built);
        if !known {
            None
        } else if built == variant {
            Some(1 + self.nodes(next?, variant)?)
        } else {
            Some(0)
        }
    }

    /// Checks that a `while` counts down (decision 5): `let mut c = n` before it, with `n` at most
    /// `MAX_BOUND`, a condition that starts `c > 0`, and `c -= 1` first in its body. Gives `n`,
    /// 0 for a loop that does not count down.
    fn while_bound(
        &mut self,
        before: Option<&ast::Stmt>,
        cond: &ast::Expr,
        body: &ast::Block,
    ) -> i128 {
        let start = if let ast::ExprKind::Binary {
            op: ast::BinaryOp::And,
            lhs,
            ..
        } = &cond.kind
        {
            lhs
        } else {
            cond
        };
        let counted = if let ast::ExprKind::Compare { operands, ops, .. } = &start.kind
            && ops[..] == [ast::CompareOp::Gt]
            && int(&operands[1]) == Some(0)
        {
            name(&operands[0])
        } else {
            None
        };
        let bound = counter(before, counted);
        let steps = steps(body.stmts.first(), counted);
        match bound {
            Some(n) if steps && (0..=i128::from(MAX_BOUND)).contains(&n) => {
                if n > 0 {
                    self.mark("reach: a loop runs its body");
                }
                n
            }
            _ => {
                self.unbounded
                    .push(format!("a `while` at byte {}", cond.span.start()));
                0
            }
        }
    }

    /// Checks that a `loop` counts down as a `while` does: `let mut c = n` before it, with `n`
    /// at most `MAX_BOUND`, `if c == 0 { break [v] }` first in its body and `c -= 1` next.
    fn loop_bound(&mut self, before: Option<&ast::Stmt>, e: &ast::Expr, body: &ast::Block) {
        // A `loop` whose first statement is a call of `panic` with a literal message ends the
        // run at its first step. Another message could jump, as `panic(o ?? continue)` does.
        if let Some(ast::StmtKind::Expr(first)) = body.stmts.first().map(|stmt| &stmt.kind)
            && let ast::ExprKind::Call { callee, args, .. } = &first.kind
            && callee.name.as_str() == "panic"
            && let [arg] = &args[..]
            && matches!(arg.value.kind, ast::ExprKind::Str(_))
        {
            self.counted.insert(e.span.start());
            return;
        }
        let guard = body.stmts.first().and_then(|stmt| {
            if let ast::StmtKind::Expr(guard) = &stmt.kind
                && let ast::ExprKind::If {
                    clauses,
                    then_block,
                    else_block: None,
                } = &guard.kind
                && let [ast::CondClause::Cond(cond)] = clauses.as_slice()
                && let ast::ExprKind::Binary {
                    op: ast::BinaryOp::Eq,
                    lhs,
                    rhs,
                    ..
                } = &cond.kind
                && int(rhs) == Some(0)
                && let [jump] = &then_block.stmts[..]
                && let ast::StmtKind::Expr(ast::Expr {
                    kind:
                        ast::ExprKind::Break {
                            label: None, value, ..
                        },
                    ..
                }) = &jump.kind
            {
                Some((name(lhs)?, value.is_some()))
            } else {
                None
            }
        });
        let counted = guard.map(|(counted, _)| counted);
        let steps = steps(body.stmts.get(1), counted);
        match (counter(before, counted), guard) {
            (Some(n), Some((_, value))) if steps && (0..=i128::from(MAX_BOUND)).contains(&n) => {
                if n > 0 {
                    self.mark("reach: a loop runs its body");
                }
                self.mark(if value {
                    "reach: a `loop` gives a value"
                } else {
                    "reach: a `loop` is a statement"
                });
                self.counted.insert(e.span.start());
            }
            _ => {}
        }
    }

    /// Walks a `kind` loop labeled `label`, if any, by `walk`, with its label open.
    fn ast_loop(&mut self, kind: &str, label: Option<&ast::Ident>, walk: impl FnOnce(&mut Self)) {
        if label.is_some() {
            self.mark(&format!("reach: a `{kind}` has a loop label"));
        }
        self.labels.push(label.map(|label| label.name));
        walk(self);
        self.labels.pop();
    }

    /// Records a `kind` jump, `break` or `continue`, that names `label`, if any.
    fn jump_label(&mut self, kind: &str, label: Option<&ast::Ident>) {
        if let Some(label) = label {
            self.mark(&format!("reach: a `{kind}` names a loop label"));
            if self.labels.last() != Some(&Some(label.name)) {
                self.mark("reach: a labeled jump leaves an inner loop");
            }
        }
    }

    /// Marks how the `else` block of a `let ... else` leaves: by the jump or the `if` that ends it.
    fn leaving(&mut self, block: &ast::Block) {
        let Some(ast::StmtKind::Expr(last)) = block.stmts.last().map(|stmt| &stmt.kind) else {
            return;
        };
        self.mark(match &last.kind {
            ast::ExprKind::Return { .. } => "let-else block return",
            ast::ExprKind::Break { .. } => "let-else block break",
            ast::ExprKind::Continue { .. } => "let-else block continue",
            ast::ExprKind::If { .. } => "let-else block if",
            ast::ExprKind::Todo { .. } => "let-else block panic",
            ast::ExprKind::Call { callee, .. } if callee.name.as_str() == "panic" => {
                "let-else block panic"
            }
            _ => return,
        });
    }

    /// Marks a jump on the right of `??`, and whether it names a loop label.
    fn jump_operand(&mut self, rhs: &ast::Expr) {
        let label = match &rhs.kind {
            ast::ExprKind::Return { .. } => {
                self.mark("?? return");
                return;
            }
            ast::ExprKind::Break { label, .. } => {
                self.mark("?? break");
                label
            }
            ast::ExprKind::Continue { label } => {
                self.mark("?? continue");
                label
            }
            _ => return,
        };
        if label.is_some() {
            self.mark("?? labelled jump");
        }
    }

    /// Marks a `break` spelled `break l -1` that reads as the label `l` and the value `-1`, or
    /// spelled `break x -1` that reads as no label and the value `x - 1`.
    fn break_reading(&mut self, jump: &ast::Expr, label: Option<&ast::Ident>, value: &ast::Expr) {
        let text = &self.source[jump.span.range()];
        match (label, &value.kind) {
            (
                Some(label),
                ast::ExprKind::Int {
                    magnitude: Some(1),
                    negative: Some(_),
                    ..
                },
            ) if text == format!("break {} -1", label.name) => {
                self.mark("reach: `break l -1` is a label and `-1`");
            }
            (
                Some(label),
                ast::ExprKind::Unary {
                    op: ast::UnaryOp::Neg,
                    operand,
                },
            ) if int(operand) == Some(1) && text == format!("break {} -1", label.name) => {
                self.mark("reach: `break l -1` is a label and `-1`");
            }
            (
                None,
                ast::ExprKind::Binary {
                    op: ast::BinaryOp::Sub,
                    lhs,
                    rhs,
                    ..
                },
            ) if int(rhs) == Some(1)
                && name(lhs).is_some_and(|x| text == format!("break {x} -1")) =>
            {
                self.mark("reach: `break x -1` is `x - 1`");
            }
            _ => {}
        }
    }

    fn ast_for(&mut self, source: &ast::ForSource, body: &ast::Block) {
        self.mark("ast::StmtKind::For");
        match source {
            ast::ForSource::Array(array) => {
                self.mark("ast::ForSource::Array");
                let len = name(array)
                    .map_or_else(|| array_len(array), |name| self.lens.get(name).copied());
                let it_helper = match &array.kind {
                    ast::ExprKind::Name(n) => matches!(n.as_str(), "it_c" | "it_r"),
                    ast::ExprKind::Move { operand, .. } => name(operand) == Some("it_once"),
                    ast::ExprKind::Call { callee, .. } => {
                        matches!(callee.name.as_str(), "ItBag" | "ItOnce" | "ItWrap")
                    }
                    _ => false,
                };
                match len {
                    Some(runs) if runs <= i128::from(MAX_BOUND) => {
                        if runs > 0 {
                            self.mark("reach: a `for` over an array runs its body");
                        }
                    }
                    _ if it_helper => {}
                    _ => self
                        .unbounded
                        .push(format!("a `for` at byte {}", array.span.start())),
                }
                self.ast_expr(array);
            }
            ast::ForSource::Range(range) => {
                self.mark("ast::ForSource::Range");
                self.ast_range(range);
                let runs = match (&range.start, &range.end) {
                    (Some(start), Some(end)) => int(start)
                        .zip(int(end))
                        .map(|(start, end)| end - start + i128::from(range.inclusive)),
                    _ => None,
                };
                match runs {
                    Some(runs) if runs <= i128::from(MAX_BOUND) => {
                        if runs > 0 {
                            self.mark("reach: a loop runs its body");
                        }
                    }
                    _ => self
                        .unbounded
                        .push(format!("a `for` at byte {}", range.span.start())),
                }
            }
        }
        self.ast_block(body);
    }

    /// Whether `range` is, for an array of each of `SAMPLE_LENS` lengths, `0 <= a <= b <= len`,
    /// where `a` is its start (0 when missing) and `b` its end, one more for `..=` (the length
    /// when missing).
    fn range_in_bounds(&self, range: &ast::Range) -> bool {
        (0..SAMPLE_LENS).all(|len| {
            let value = |bound: &Option<Box<ast::Expr>>| {
                bound
                    .as_ref()
                    .map(|bound| bound_value(bound, len, &self.offsets))
            };
            let Some(start) = value(&range.start).unwrap_or(Some(0)) else {
                return false;
            };
            let length = i128::try_from(len).expect("a sample length should fit");
            let end = match value(&range.end) {
                None => length,
                Some(Some(end)) => end + i128::from(range.inclusive),
                Some(None) => return false,
            };
            0 <= start && start <= end && end <= length
        })
    }

    /// The bounds of a range, and whether it is inclusive.
    fn ast_range(&mut self, range: &ast::Range) {
        self.mark(&format!("ast::Range.inclusive = {}", range.inclusive));
        for bound in [&range.start, &range.end].into_iter().flatten() {
            self.ast_expr(bound);
        }
    }

    fn ast_let(&mut self, mutable: bool, name: &str, ty: Option<&ast::TypeExpr>, init: &ast::Expr) {
        self.mark("ast::StmtKind::Let");
        if mutable {
            self.immutable.remove(name);
        } else {
            self.immutable.insert(name.to_string());
        }
        if let Some(len) = array_len(init) {
            self.lens.insert(name.to_string(), len);
        }
        let values: Option<Vec<i128>> = (0..SAMPLE_LENS)
            .map(|len| bound_value(init, len, &self.offsets))
            .collect();
        if let Some(values) = values {
            self.offsets.insert(name.to_string(), values);
        }
        if let Some(ty) = ty {
            self.type_expr(ty);
            if let ast::ExprKind::Name(src) = &init.kind {
                self.settle_open_array(src.as_str());
                if ty.optional == 0
                    && let ast::TypeKind::Any(inner) = &ty.kind
                    && matches!(&inner.kind, ast::TypeKind::Name(iface) if iface.as_str() == "Display")
                    && self
                        .open_ints
                        .contains(&(self.func.clone(), src.as_str().to_string()))
                {
                    self.mark(OPEN_TO_ANY);
                }
            }
        } else {
            self.mark_untyped_open_let(name, init);
        }
        self.ast_expr(init);
    }

    fn mark_untyped_open_let(&mut self, name: &str, init: &ast::Expr) {
        let open_none = matches!(&init.kind, ast::ExprKind::NoneLit)
            || matches!(
                &init.kind,
                ast::ExprKind::Field { base, name, .. }
                    if enum_name(base) == Some("Option") && name.name.as_str() == "None"
            );
        let open_array = matches!(
            &init.kind,
            ast::ExprKind::ArrayLit(elements) if elements.is_empty()
        ) || matches!(
            &init.kind,
            ast::ExprKind::ArrayFill { value, .. }
                if matches!(value.kind, ast::ExprKind::NoneLit)
        );
        let open_int_fill = matches!(
            &init.kind,
            ast::ExprKind::ArrayFill { value, .. }
                if matches!(value.kind, ast::ExprKind::Int { .. })
        );
        let open_fields = self.open_param_fields(init);
        let open_generic_variant = matches!(
            &init.kind,
            ast::ExprKind::MethodCall { receiver, method, .. }
                if enum_name(receiver)
                    .is_some_and(|n| self.generic_enums.contains(n)
                        && self
                            .variants
                            .get(n)
                            .is_some_and(|vs| vs.iter().any(|v| v == method.name.as_str())))
        );
        if open_none {
            self.mark(OPEN_NONE_LET);
            self.open_lets
                .entry(self.func.clone())
                .or_default()
                .insert(name.to_string());
        } else if open_array {
            self.mark(OPEN_ARRAY_LET);
            self.open_lets
                .entry(self.func.clone())
                .or_default()
                .insert(name.to_string());
            self.unsettled_open_arrays
                .insert((self.func.clone(), name.to_string()));
        } else if open_int_fill {
            self.open_lets
                .entry(self.func.clone())
                .or_default()
                .insert(name.to_string());
        } else if matches!(init.kind, ast::ExprKind::Int { .. }) {
            self.open_lets
                .entry(self.func.clone())
                .or_default()
                .insert(name.to_string());
            self.open_ints.insert((self.func.clone(), name.to_string()));
        } else if !open_fields.is_empty() {
            self.open_field_lets
                .insert((self.func.clone(), name.to_string()), open_fields);
        } else if open_generic_variant {
            self.open_enum_lets
                .entry(self.func.clone())
                .or_default()
                .insert(name.to_string());
        }
    }

    fn open_param_fields(&self, init: &ast::Expr) -> FxHashSet<String> {
        let mut fields = FxHashSet::default();
        let ast::ExprKind::Call {
            callee,
            args,
            types,
            ..
        } = &init.kind
        else {
            return fields;
        };
        if !types.is_empty() {
            return fields;
        }
        let Some(param_fields) = self.generic_param_fields.get(callee.name.as_str()) else {
            return fields;
        };
        for (idx, arg) in args.iter().enumerate() {
            if !is_open_field_value(&arg.value) {
                continue;
            }
            if let Some(label) = &arg.label {
                let label_str = label.name.as_str();
                if param_fields.iter().any(|(_, fname)| fname == label_str) {
                    fields.insert(label_str.to_string());
                }
            } else if let Some((_, fname)) = param_fields.iter().find(|(f_idx, _)| *f_idx == idx) {
                fields.insert(fname.clone());
            }
        }
        fields
    }

    fn settle_open_array(&mut self, name: &str) {
        self.unsettled_open_arrays
            .remove(&(self.func.clone(), name.to_string()));
    }

    fn is_open_let_name(&self, expr: &ast::Expr) -> bool {
        let ast::ExprKind::Name(name) = &expr.kind else {
            return false;
        };
        self.open_lets
            .get(&self.func)
            .is_some_and(|names| names.contains(name.as_str()))
    }

    fn is_open_field_write(&self, base: &ast::Expr, field: &str) -> bool {
        let ast::ExprKind::Name(name) = &base.kind else {
            return false;
        };
        self.open_field_lets
            .get(&(self.func.clone(), name.as_str().to_string()))
            .is_some_and(|fields| fields.contains(field))
    }

    fn is_open_enum_let_name(&self, expr: &ast::Expr) -> bool {
        let ast::ExprKind::Name(name) = &expr.kind else {
            return false;
        };
        self.open_enum_lets
            .get(&self.func)
            .is_some_and(|names| names.contains(name.as_str()))
    }

    fn block_tail_open_let(&self, block: &ast::Block) -> bool {
        matches!(
            block.stmts.last().map(|s| &s.kind),
            Some(ast::StmtKind::Expr(expr)) if self.is_open_let_name(expr)
        )
    }

    /// Returns whether any open `let` is pushed in one branch and indexed in the other. Also
    /// returns each open `let` name pushed in `then_block` and indexed in `else_block`.
    fn dependent_open_names(
        &self,
        then_block: &ast::Block,
        else_block: &ast::Block,
    ) -> (bool, Vec<String>) {
        let Some(names) = self.open_lets.get(&self.func) else {
            return (false, Vec::new());
        };
        let mut any = false;
        let mut pushed_then = Vec::new();
        for name in names {
            if block_pushes(then_block, name) && block_indexes_method(else_block, name) {
                any = true;
                pushed_then.push(name.clone());
            } else if block_pushes(else_block, name) && block_indexes_method(then_block, name) {
                any = true;
            }
        }
        (any, pushed_then)
    }

    fn mark_open_assign(&mut self, target: &ast::Expr) {
        if let ast::ExprKind::Name(local) = &target.kind {
            if self.is_open_let_name(target) {
                self.mark(OPEN_WRITE_ASSIGN);
            }
            self.settle_open_array(local.as_str());
        } else if let ast::ExprKind::Index { base, .. } = &target.kind {
            if self.is_open_let_name(base) {
                self.mark(OPEN_WRITE_ELEMENT);
            }
            if let ast::ExprKind::Name(local) = &base.kind {
                self.settle_open_array(local.as_str());
            }
        } else if let ast::ExprKind::Field { base, name, .. } = &target.kind
            && self.is_open_field_write(base, name.name.as_str())
        {
            self.mark(OPEN_WRITE_FIELD);
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one arm per statement kind keeps the AST walk in one place"
    )]
    fn ast_stmt(&mut self, stmt: &ast::Stmt) {
        match &stmt.kind {
            ast::StmtKind::Let {
                ty,
                init,
                name,
                mutable,
            } => self.ast_let(mutable.is_some(), name.name.as_str(), ty.as_ref(), init),
            ast::StmtKind::LetElse {
                mutable,
                pattern,
                value,
                else_block,
            } => {
                self.mark("ast::StmtKind::LetElse");
                if mutable.is_some() {
                    self.mark("let-else mut");
                }
                self.ast_pattern(pattern);
                self.ast_expr(value);
                if let Some(block) = else_block {
                    self.leaving(block);
                    self.ast_block(block);
                }
            }
            ast::StmtKind::While {
                label,
                clauses,
                body,
                ..
            } => {
                let has_let = clauses
                    .iter()
                    .any(|c| matches!(c, ast::CondClause::Let { .. }));
                let name = if has_let { "while let" } else { "while" };
                self.ast_loop(name, label.as_ref(), |walk| {
                    if has_let {
                        walk.mark("ast::StmtKind::WhileLet");
                    } else {
                        walk.mark("ast::StmtKind::While");
                    }
                    for clause in clauses {
                        match clause {
                            ast::CondClause::Cond(expr) => {
                                walk.mark("ast::CondClause::Cond");
                                walk.ast_expr(expr);
                            }
                            ast::CondClause::Let { pattern, value, .. } => {
                                walk.mark("ast::CondClause::Let");
                                walk.ast_pattern(pattern);
                                walk.ast_expr(value);
                            }
                        }
                    }
                    walk.ast_block(body);
                });
            }
            ast::StmtKind::For {
                label,
                source,
                body,
                ..
            } => self.ast_loop("for", label.as_ref(), |walk| walk.ast_for(source, body)),
            ast::StmtKind::Assign { target, value } => {
                self.mark("ast::StmtKind::Assign");
                self.through_optional(target);
                if name(target).is_some() {
                    self.assigns.insert(value.span.start());
                }
                self.mark_open_assign(target);
                self.target(target);
                self.ast_expr(value);
            }
            ast::StmtKind::CompoundAssign {
                op, target, value, ..
            } => {
                self.mark("ast::StmtKind::CompoundAssign");
                self.through_optional(target);
                self.compounds.insert(stmt.span.start());
                if *op == ast::BinaryOp::Add && name(target).is_some() {
                    self.adds.insert(stmt.span.start());
                }
                if matches!(target.kind, ast::ExprKind::Field { .. }) {
                    self.mark("reach: a compound assignment targets a field");
                }
                match op {
                    ast::BinaryOp::BitAnd => self.mark("reach: compound &="),
                    ast::BinaryOp::BitOr => self.mark("reach: compound |="),
                    ast::BinaryOp::BitXor => self.mark("reach: compound ^="),
                    ast::BinaryOp::Shl => self.mark("reach: compound <<="),
                    ast::BinaryOp::Shr => self.mark("reach: compound >>="),
                    ast::BinaryOp::Add
                    | ast::BinaryOp::Sub
                    | ast::BinaryOp::Mul
                    | ast::BinaryOp::Div
                    | ast::BinaryOp::Rem
                    | ast::BinaryOp::And
                    | ast::BinaryOp::Or
                    | ast::BinaryOp::Eq
                    | ast::BinaryOp::Ne => {}
                }
                self.binary_op(*op);
                self.target(target);
                self.ast_expr(value);
            }
            ast::StmtKind::Expr(e) => {
                self.mark("ast::StmtKind::Expr");
                // A statement `if`: not a value `if`, written `(if ...)`, nor an `else if`,
                // which the parser folds into a statement of the `else` block.
                let before = self.source[..e.span.start()].trim_end();
                let bare = !before.ends_with('(') && !before.ends_with("else");
                if matches!(e.kind, ast::ExprKind::If { .. }) && bare && jumps(stmt) {
                    self.mark("reach: an `if` statement jumps in every branch");
                }
                self.ast_expr(e);
            }
        }
    }

    fn binary_op(&mut self, op: ast::BinaryOp) {
        self.mark(match op {
            ast::BinaryOp::Add => "ast::BinaryOp::Add",
            ast::BinaryOp::Sub => "ast::BinaryOp::Sub",
            ast::BinaryOp::Mul => "ast::BinaryOp::Mul",
            ast::BinaryOp::Div => "ast::BinaryOp::Div",
            ast::BinaryOp::Rem => "ast::BinaryOp::Rem",
            ast::BinaryOp::BitAnd => "ast::BinaryOp::BitAnd",
            ast::BinaryOp::BitOr => "ast::BinaryOp::BitOr",
            ast::BinaryOp::BitXor => "ast::BinaryOp::BitXor",
            ast::BinaryOp::Shl => "ast::BinaryOp::Shl",
            ast::BinaryOp::Shr => "ast::BinaryOp::Shr",
            ast::BinaryOp::And => "ast::BinaryOp::And",
            ast::BinaryOp::Or => "ast::BinaryOp::Or",
            ast::BinaryOp::Eq => "ast::BinaryOp::Eq",
            ast::BinaryOp::Ne => "ast::BinaryOp::Ne",
        });
    }

    /// Records a `panic` or `todo` message written as a literal.
    fn message(&mut self, args: &[ast::Arg]) {
        if let [arg] = args
            && let ast::ExprKind::Str(text) = &arg.value.kind
        {
            self.messages.push(text.clone());
        }
    }

    fn ast_args(&mut self, args: &[ast::Arg]) {
        for arg in args {
            self.ast_expr(&arg.value);
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one arm per node kind, so the walk reads in one place"
    )]
    fn ast_expr(&mut self, e: &ast::Expr) {
        match &e.kind {
            ast::ExprKind::Int { .. } => self.mark("ast::ExprKind::Int"),
            ast::ExprKind::Float(_) => self.mark("ast::ExprKind::Float"),
            ast::ExprKind::Bool(_) => self.mark("ast::ExprKind::Bool"),
            ast::ExprKind::Char(_) => self.mark("ast::ExprKind::Char"),
            ast::ExprKind::Byte(_) => self.mark("ast::ExprKind::Byte"),
            ast::ExprKind::ByteStr(_) => self.mark("ast::ExprKind::ByteStr"),
            ast::ExprKind::Str(text) => {
                self.mark("ast::ExprKind::Str");
                if text.chars().any(|c| "\t\\\"'{}\0\r\n\u{1F600}".contains(c)) {
                    self.mark("reach: a string literal holds an escape");
                }
            }
            ast::ExprKind::Interpolate(parts) => {
                self.mark("ast::ExprKind::Interpolate");
                for part in parts {
                    self.ast_expr(&part.value);
                    if let Some(spec) = part.spec {
                        self.mark(&format!("ast::FormatSpec.pretty = {}", spec.pretty));
                        if spec.pretty {
                            self.pretty_parts.insert(part.value.span.start());
                        }
                    }
                    self.mark(&format!("ast::Part.bad_spec = {}", part.bad_spec));
                    if let Some(align) = part.spec.and_then(|spec| spec.align) {
                        self.mark(match align {
                            ast::Align::Left => "ast::Align::Left",
                            ast::Align::Right => "ast::Align::Right",
                            ast::Align::Center => "ast::Align::Center",
                        });
                    }
                }
            }
            ast::ExprKind::Name(name) => {
                self.mark("ast::ExprKind::Name");
                if name.as_str() != "depth" && self.params.iter().any(|p| p == name.as_str()) {
                    self.mark("reach: a parameter other than `depth` is read");
                }
            }
            ast::ExprKind::Applied { types, .. } => {
                self.mark("ast::ExprKind::Applied");
                for ty in types {
                    self.type_expr(ty);
                }
            }
            ast::ExprKind::Call {
                callee,
                args,
                types,
                ..
            } => {
                self.mark("ast::ExprKind::Call");
                let callee = callee.name.as_str();
                if callee == "Some" {
                    self.mark("reach: `Some` builds an optional");
                }
                if callee == "Ok" || callee == "Err" {
                    self.mark(&format!("reach: `{callee}` builds a `Result`"));
                }
                self.generic_call(callee, types.is_empty());
                if types.is_empty() && self.generic_funcs.contains(callee) {
                    if args.iter().any(|arg| self.is_open_let_name(&arg.value)) {
                        self.mark(OPEN_JOIN_CALL);
                    }
                    if args
                        .iter()
                        .any(|arg| arg.mut_keyword.is_some() && self.is_open_let_name(&arg.value))
                    {
                        self.mark(OPEN_MUT_ARG);
                    }
                }
                if self.aliases.contains(callee) {
                    self.mark("reach: an object is built through an alias");
                }
                if let [arg] = args.as_slice()
                    && let Some(num) = crate::number::active_by_name(callee)
                {
                    match num.number_type() {
                        Some(NumberType::Int(int)) => {
                            if arg
                                .label
                                .as_ref()
                                .is_some_and(|l| l.name.as_str() == "wrapping")
                            {
                                self.mark(&format!("wrapping conversion {}", int.name()));
                            } else if arg.label.is_none()
                                && matches!(&arg.value.kind, ast::ExprKind::Int { .. })
                            {
                                self.mark(&format!("typed literal {}", int.name()));
                            }
                        }
                        Some(NumberType::Float(FloatType::F32)) => {
                            let is_lit = matches!(
                                &arg.value.kind,
                                ast::ExprKind::Float(_) | ast::ExprKind::Int { .. }
                            ) || matches!(
                                &arg.value.kind,
                                ast::ExprKind::Unary {
                                    op: ast::UnaryOp::Neg,
                                    operand,
                                } if matches!(
                                    &operand.kind,
                                    ast::ExprKind::Float(_) | ast::ExprKind::Int { .. }
                                )
                            );
                            if arg.label.is_none() && is_lit {
                                self.mark("typed literal f32");
                            }
                        }
                        Some(NumberType::Float(FloatType::F64)) | None => {}
                    }
                }
                self.mark(&format!("prelude {callee}"));
                if callee == "panic" {
                    self.message(args);
                }
                if self.funcs.contains(callee) {
                    if callee == self.func {
                        self.mark("reach: a function calls itself");
                    }
                    let depth = args.first().and_then(|arg| int(&arg.value));
                    if self.func == "main" && depth.is_some_and(|depth| depth >= 1) {
                        self.mark("reach: `main` calls a function at a depth of 1 or more");
                    }
                }
                if !matches!(callee, "print" | "dbg") {
                    for arg in args {
                        if let ast::ExprKind::Name(local) = &arg.value.kind {
                            self.settle_open_array(local.as_str());
                        }
                    }
                }
                self.ast_args(args);
            }
            ast::ExprKind::Todo { args, .. } => {
                self.mark("ast::ExprKind::Todo");
                self.message(args);
                self.ast_args(args);
            }
            ast::ExprKind::SelfValue => self.mark("ast::ExprKind::SelfValue"),
            ast::ExprKind::NoneLit => self.mark("ast::ExprKind::NoneLit"),
            ast::ExprKind::DotVariant { args, .. } => {
                self.mark("ast::ExprKind::DotVariant");
                if let Some((args, _)) = args {
                    self.ast_args(args);
                }
            }
            ast::ExprKind::Field { base, name, safe } => {
                self.mark("ast::ExprKind::Field");
                self.mark(&format!("ast::ExprKind::Field.safe = {safe}"));
                if enum_name(base) == Some("Option") && name.name.as_str() == "None" {
                    self.mark("reach: `Option.None` or `Option<..>.None`");
                }
                if let ast::ExprKind::Name(n) = &base.kind {
                    match n.as_str() {
                        "f32" | "f64" => {
                            self.mark(&format!("{}.{}", n.as_str(), name.name.as_str()));
                        }
                        name_str => {
                            if let Some(int) =
                                crate::number::active_by_name(name_str).and_then(Type::int_type)
                                && matches!(name.name.as_str(), "min" | "max")
                            {
                                self.mark(&format!("{}.{}", int.name(), name.name.as_str()));
                            }
                        }
                    }
                }
                self.ast_expr(base);
            }
            ast::ExprKind::MethodCall {
                receiver,
                method,
                args,
                safe,
                ..
            } => {
                self.mark("ast::ExprKind::MethodCall");
                self.mark(&format!("ast::ExprKind::MethodCall.safe = {safe}"));
                if enum_name(receiver) == Some("Option") && method.name.as_str() == "Some" {
                    self.mark("reach: `Some` builds an optional");
                }
                if enum_name(receiver).is_some_and(|n| self.aliases.contains(n)) {
                    self.mark("reach: a variant is named through an alias");
                }
                let built = enum_name(receiver)
                    .and_then(|receiver| self.variants.get(receiver))
                    .is_some_and(|variants| variants.iter().any(|v| v == method.name.as_str()));
                if built && name(receiver).is_some_and(|n| self.generic_enums.contains(n)) {
                    self.mark("reach: a generic variant is built with inferred type arguments");
                }
                if built && !args.is_empty() {
                    self.mark(if args.iter().all(|arg| arg.label.is_some()) {
                        "reach: a variant is built with labeled fields"
                    } else {
                        "reach: a variant is built with positional fields"
                    });
                }
                if self.is_open_let_name(receiver) {
                    match method.name.as_str() {
                        "push" => {
                            self.mark(OPEN_WRITE_PUSH);
                            if let ast::ExprKind::Name(local) = &receiver.kind {
                                self.settle_open_array(local.as_str());
                            }
                        }
                        "len" => {
                            if let ast::ExprKind::Name(local) = &receiver.kind
                                && self
                                    .unsettled_open_arrays
                                    .contains(&(self.func.clone(), local.as_str().to_string()))
                            {
                                self.mark(OPEN_RECEIVER_LEN);
                            }
                        }
                        "contains" => self.mark(OPEN_RECEIVER_CONTAINS),
                        _ => {}
                    }
                }
                self.ast_expr(receiver);
                self.ast_args(args);
            }
            ast::ExprKind::Unary { op, operand } => {
                self.mark("ast::ExprKind::Unary");
                self.mark(match op {
                    ast::UnaryOp::Neg => "ast::UnaryOp::Neg",
                    ast::UnaryOp::Not => "ast::UnaryOp::Not",
                    ast::UnaryOp::BitNot => "ast::UnaryOp::BitNot",
                });
                self.ast_expr(operand);
            }
            ast::ExprKind::Move { operand, .. } => {
                self.mark("ast::ExprKind::Move");
                self.ast_expr(operand);
            }
            ast::ExprKind::Fail { operand, .. } => {
                self.mark("ast::ExprKind::Fail");
                self.ast_expr(operand);
            }
            ast::ExprKind::Try { operand, .. } => {
                self.mark("ast::ExprKind::Try");
                self.tries.insert(e.span.start());
                self.ast_expr(operand);
            }
            ast::ExprKind::Binary { op, lhs, rhs, .. } => {
                self.mark("ast::ExprKind::Binary");
                self.binary_op(*op);
                if !self.in_const
                    && matches!(
                        op,
                        ast::BinaryOp::Add
                            | ast::BinaryOp::Sub
                            | ast::BinaryOp::Mul
                            | ast::BinaryOp::Div
                            | ast::BinaryOp::Rem
                    )
                {
                    self.arithmetic.insert(e.span.start());
                }
                if matches!(op, ast::BinaryOp::Eq | ast::BinaryOp::Ne)
                    && [lhs, rhs]
                        .iter()
                        .any(|e| matches!(e.kind, ast::ExprKind::NoneLit))
                {
                    self.mark("reach: `==` or `!=` compares with `None`");
                }
                if matches!(
                    op,
                    ast::BinaryOp::Add | ast::BinaryOp::Mul | ast::BinaryOp::Eq | ast::BinaryOp::Ne
                ) && [lhs, rhs].iter().any(|side| self.is_open_let_name(side))
                {
                    self.mark(OPEN_JOIN_BINARY);
                }
                self.ast_expr(lhs);
                self.ast_expr(rhs);
            }
            ast::ExprKind::Compare { operands, ops, .. } => {
                self.mark("ast::ExprKind::Compare");
                for op in ops {
                    self.mark(match op {
                        ast::CompareOp::Lt => "ast::CompareOp::Lt",
                        ast::CompareOp::Le => "ast::CompareOp::Le",
                        ast::CompareOp::Gt => "ast::CompareOp::Gt",
                        ast::CompareOp::Ge => "ast::CompareOp::Ge",
                    });
                }
                for operand in operands {
                    self.ast_expr(operand);
                }
            }
            ast::ExprKind::Coalesce { lhs, rhs, .. } => {
                self.mark("ast::ExprKind::Coalesce");
                self.coalesces.insert(e.span.start());
                if matches!(rhs.kind, ast::ExprKind::Fail { .. }) {
                    self.mark("reach: `?? fail`");
                }
                if self.is_open_let_name(lhs) {
                    self.mark(OPEN_JOIN_COALESCE);
                }
                self.jump_operand(rhs);
                self.ast_expr(lhs);
                self.ast_expr(rhs);
            }
            ast::ExprKind::ArrayLit(elements) => {
                self.mark("ast::ExprKind::ArrayLit");
                if elements.len() >= 2 && elements.iter().any(|elem| self.is_open_let_name(elem)) {
                    self.mark(OPEN_JOIN_ARRAY);
                }
                for element in elements {
                    self.ast_expr(element);
                }
            }
            ast::ExprKind::ArrayFill { value, len } => {
                self.mark("ast::ExprKind::ArrayFill");
                self.ast_expr(value);
                self.ast_expr(len);
            }
            ast::ExprKind::Index { base, index }
                if matches!(index.kind, ast::ExprKind::Range(_)) =>
            {
                self.mark("ast::ExprKind::Index");
                let ast::ExprKind::Range(range) = &index.kind else {
                    unreachable!("the guard should have matched a range")
                };
                if self.range_in_bounds(range) {
                    self.mark("reach: a range is in bounds");
                } else {
                    self.out_of_bounds
                        .push(format!("a range at byte {}", range.span.start()));
                }
                self.ast_expr(base);
                self.ast_expr(index);
            }
            ast::ExprKind::Index { base, index } => {
                self.mark("ast::ExprKind::Index");
                let len =
                    name(base).map_or_else(|| array_len(base), |name| self.lens.get(name).copied());
                match (len, int(index)) {
                    (Some(len), Some(at)) if (0..len).contains(&at) => {
                        self.mark("reach: an index is in bounds");
                        if let Some(local) = name(base)
                            && !self.writing
                        {
                            self.mark("reach: an index reads a local");
                            if self.immutable.contains(local) {
                                self.mark("reach: an index reads an immutable local");
                            }
                        }
                        if name(base).is_none() {
                            self.mark("reach: an index reads an array literal in bounds");
                        }
                    }
                    (Some(1), Some(1))
                        if name(base).is_none() && self.later.contains(&e.span.start()) =>
                    {
                        self.mark("reach: an index is meant to panic");
                    }
                    // An `if true` dependent join puts `v[0]` in its unreachable `else` branch.
                    (Some(0), Some(0))
                        if name(base).is_some_and(|local| self.dependent_open.contains(local)) => {}
                    // A place with a length guard: the index is a literal the guard keeps in
                    // bounds, or a remainder by the length itself.
                    (_, at) if self.guards_index(base, at, index) => {
                        if len.is_none() {
                            self.mark("reach: a guard keeps an index of a field in bounds");
                        }
                    }
                    // Fixed stored-range helper indexes in `Gen::iterators_and_extensions`.
                    _ if matches!(
                        (name(base), name(index)),
                        (Some("it_xs" | "it_s"), Some("it_r" | "it_one"))
                    ) => {}
                    _ => self
                        .out_of_bounds
                        .push(format!("an index at byte {}", e.span.start())),
                }
                self.ast_expr(base);
                self.ast_expr(index);
            }
            ast::ExprKind::Range(range) => {
                self.mark("ast::ExprKind::Range");
                self.ast_range(range);
            }
            ast::ExprKind::If {
                clauses,
                then_block,
                else_block,
            } => {
                let has_let = clauses
                    .iter()
                    .any(|c| matches!(c, ast::CondClause::Let { .. }));
                if has_let {
                    self.mark("ast::ExprKind::IfLet");
                } else {
                    self.mark("ast::ExprKind::If");
                }
                let mut pushed_then = Vec::new();
                if let Some(block) = else_block {
                    self.later_branch(block);
                    if self.block_tail_open_let(then_block) || self.block_tail_open_let(block) {
                        self.mark(OPEN_JOIN_IF);
                    }
                    let (dependent, pushed) = self.dependent_open_names(then_block, block);
                    if dependent {
                        self.mark(OPEN_DEPENDENT_IF);
                    }
                    if let [ast::CondClause::Cond(cond)] = clauses.as_slice()
                        && matches!(cond.kind, ast::ExprKind::Bool(true))
                    {
                        pushed_then = pushed;
                    }
                }
                let guards = self.guarded.len();
                for clause in clauses {
                    match clause {
                        ast::CondClause::Cond(expr) => {
                            self.mark("ast::CondClause::Cond");
                            self.ast_expr(expr);
                            length_guards(expr, &mut self.guarded);
                        }
                        ast::CondClause::Let { pattern, value, .. } => {
                            self.mark("ast::CondClause::Let");
                            self.ast_pattern(pattern);
                            self.ast_expr(value);
                        }
                    }
                }
                self.ast_block(then_block);
                self.guarded.truncate(guards);
                if let Some(block) = else_block {
                    let added: Vec<String> = pushed_then
                        .into_iter()
                        .filter(|name| self.dependent_open.insert(name.clone()))
                        .collect();
                    self.ast_block(block);
                    for name in added {
                        self.dependent_open.remove(&name);
                    }
                }
            }
            ast::ExprKind::Is {
                scrutinee, pattern, ..
            } => {
                self.mark("ast::ExprKind::Is");
                self.ast_expr(scrutinee);
                self.ast_pattern(pattern);
            }
            ast::ExprKind::Match {
                scrutinee, arms, ..
            } => {
                self.mark("ast::ExprKind::Match");
                if self.in_generic {
                    self.mark("reach: a generic function matches a generic enum");
                }
                if arms.iter().any(|arm| self.is_open_let_name(&arm.body)) {
                    self.mark(OPEN_JOIN_MATCH);
                }
                if self.is_open_let_name(scrutinee) {
                    for arm in arms {
                        if pattern_has_literal(&arm.pattern) {
                            self.mark(OPEN_MATCH_LITERAL);
                        }
                        if pattern_has_qualified_variant(&arm.pattern) {
                            self.mark(OPEN_MATCH_VARIANT);
                        }
                    }
                }
                if self.is_open_enum_let_name(scrutinee)
                    && arms
                        .iter()
                        .any(|arm| matches!(arm.pattern.kind, ast::PatternKind::Or(_)))
                {
                    self.mark(OPEN_MATCH_OR);
                }
                self.ast_expr(scrutinee);
                for arm in arms {
                    self.ast_pattern(&arm.pattern);
                    if let Some(guard) = &arm.guard {
                        self.ast_expr(guard);
                    }
                    self.ast_expr(&arm.body);
                }
            }
            ast::ExprKind::Loop {
                label,
                body,
                breaks,
                ..
            } => {
                self.mark("ast::ExprKind::Loop");
                self.mark(&format!("ast::ExprKind::Loop.breaks = {breaks}"));
                if !self.counted.contains(&e.span.start()) {
                    self.unbounded
                        .push(format!("a `loop` at byte {}", e.span.start()));
                }
                self.ast_loop("loop", label.as_ref(), |walk| walk.ast_block(body));
            }
            ast::ExprKind::Return { value, .. } => {
                self.mark("ast::ExprKind::Return");
                if let Some(value) = value {
                    self.ast_expr(value);
                }
            }
            ast::ExprKind::Break { label, value, .. } => {
                self.mark("ast::ExprKind::Break");
                self.jump_label("break", label.as_ref());
                if let Some(value) = value {
                    if self.is_open_let_name(value) {
                        self.mark(OPEN_JOIN_BREAK);
                    }
                    if label.is_some() {
                        self.mark("reach: a labeled `break` gives a value");
                    }
                    self.break_reading(e, label.as_ref(), value);
                    self.ast_expr(value);
                }
            }
            ast::ExprKind::Continue { label } => {
                self.mark("ast::ExprKind::Continue");
                self.jump_label("continue", label.as_ref());
            }
            ast::ExprKind::Block(block) => {
                self.mark("ast::ExprKind::Block");
                if self.in_const {
                    self.misplaced
                        .push(format!("a block in a constant: {block}"));
                }
                self.ast_block(block);
            }
            ast::ExprKind::Closure(closure) => {
                self.mark("ast::ExprKind::Closure");
                self.ast_expr(&closure.body);
            }
        }
    }

    fn ast_pattern(&mut self, pattern: &ast::Pattern) {
        match &pattern.kind {
            ast::PatternKind::Wild => self.mark("ast::PatternKind::Wild"),
            ast::PatternKind::Name(_) => self.mark("ast::PatternKind::Name"),
            ast::PatternKind::None => self.mark("ast::PatternKind::None"),
            ast::PatternKind::Variant { fields, .. } => {
                self.mark("ast::PatternKind::Variant");
                for field in fields {
                    self.ast_pattern(field);
                }
            }
            ast::PatternKind::Literal(literal) => {
                self.mark("ast::PatternKind::Literal");
                self.literal(literal);
            }
            ast::PatternKind::Range {
                start,
                end,
                inclusive,
            } => {
                self.mark("ast::PatternKind::Range");
                self.mark(&format!("ast::PatternKind::Range.inclusive = {inclusive}"));
                for bound in [start, end] {
                    match bound {
                        ast::Bound::Literal(literal) => {
                            self.mark("ast::Bound::Literal");
                            self.literal(literal);
                        }
                        ast::Bound::Name(_) => self.mark("ast::Bound::Name"),
                    }
                }
            }
            ast::PatternKind::Or(alternatives) => {
                self.mark("ast::PatternKind::Or");
                for alternative in alternatives {
                    self.ast_pattern(alternative);
                }
            }
        }
    }

    fn literal(&mut self, literal: &ast::Literal) {
        self.mark(match literal {
            ast::Literal::Int { .. } => "ast::Literal::Int",
            ast::Literal::Char(_) => "ast::Literal::Char",
            ast::Literal::Byte(_) => "ast::Literal::Byte",
            ast::Literal::Str(_) => "ast::Literal::Str",
            ast::Literal::Bool(_) => "ast::Literal::Bool",
        });
    }

    /// Returns prelude function indices whose body contains `ExprKind::TypeName`.
    fn prelude_type_name_funcs(program: &tir::Program, user_funcs: usize) -> FxHashSet<usize> {
        (user_funcs..program.functions.len())
            .filter(|&i| {
                let mut found = false;
                program.functions[i].body.visit_nodes(&mut |node| {
                    if let tir::Node::Expr(expr) = node
                        && matches!(expr.kind, tir::ExprKind::TypeName(_))
                    {
                        found = true;
                    }
                });
                found
            })
            .collect()
    }

    #[expect(
        clippy::too_many_lines,
        reason = "indexes program metadata, conformances, and prelude keys before walking TIR"
    )]
    fn tir(&mut self, program: &tir::Program) {
        self.result = program.enums.iter().position(|e| e.name == "Result");
        self.field_types(program);
        for field in program
            .enums
            .iter()
            .flat_map(|e| e.variants.iter().flat_map(|v| &v.fields))
        {
            self.mark(match field.rank {
                tir::Rank::Plain => "tir::Rank::Plain",
                tir::Rank::Own => "tir::Rank::Own",
                tir::Rank::Open => "tir::Rank::Open",
                tir::Rank::Late => "tir::Rank::Late",
                tir::Rank::Assoc => "tir::Rank::Assoc",
                tir::Rank::Never => "tir::Rank::Never",
            });
            match field.ty.inline_type() {
                Some(tir::Inline::Enum(_)) => self.mark("tir::Inline::Enum"),
                Some(tir::Inline::Struct(_)) => self.mark("tir::Inline::Struct"),
                None => {}
            }
        }
        for (id, e) in program.enums.iter().enumerate() {
            self.option_shaped(id, e);
        }
        self.interface_names = program.interfaces.iter().map(|i| i.name.clone()).collect();
        self.function_names = program.functions.iter().map(|f| f.name.clone()).collect();
        self.raw_prelude_keys = program
            .functions
            .iter()
            .map(|f| raw_prelude_key(program, f))
            .collect();
        self.struct_names = program.structs.iter().map(|s| s.name.clone()).collect();
        self.enum_names = program.enums.iter().map(|e| e.name.clone()).collect();
        // A method of an `extend` block over a generic type is named for the type it extends,
        // `G0<T>.top`, and a method of a class for its class alone.
        self.picked.clear();
        let mut seen: FxHashSet<(tir::InterfaceId, Type)> = FxHashSet::default();
        let mut again: FxHashSet<(tir::InterfaceId, Type)> = FxHashSet::default();
        for (interface, conformance) in program.conformances.iter() {
            if !seen.insert((interface, conformance.target)) {
                again.insert((interface, conformance.target));
            }
        }
        // A call of the method of a block picks it by its expected type when the type has no
        // method of its own by the name: the type's own, in its body, are not the block's.
        // shortcut: only a type that two conformances without type parameters name is counted.
        // Each of them covers the type, so a call must pick one by its expected type; a conformance
        // with parameters may hold or not under bounds that the tree does not carry, and a call
        // of one may have no other that holds. Upgrade when the tree carries the bounds.
        let mut concrete: FxHashMap<(tir::InterfaceId, Type), usize> = FxHashMap::default();
        for (interface, conformance) in program.conformances.iter() {
            if conformance.type_params == 0 {
                *concrete.entry((interface, conformance.target)).or_default() += 1;
            }
        }
        for (interface, conformance) in program.conformances.iter() {
            if conformance.target == Type::STRING {
                self.mark("types::Head::String");
            }
            for &method in &conformance.methods {
                match method {
                    tir::Meets::Own(_) => self.mark("tir::Meets::Own"),
                    tir::Meets::Default(_) => self.mark("tir::Meets::Default"),
                }
            }
            if conformance.type_params == 0 && concrete[&(interface, conformance.target)] > 1 {
                let blocks = (conformance.methods.iter().map(|m| m.func().0))
                    .filter(|&f| program.functions[f].conformance.is_some());
                self.picked.extend(blocks);
            }
            // A `string`, a class or an array is reference counted.
            let counted = conformance
                .assoc
                .iter()
                .flatten()
                .any(|choice| matches!(choice.kind(), TypeKind::String | TypeKind::Array(_)));
            if counted {
                self.mark("reach: an associated type's choice is counted");
            }
        }
        if !again.is_empty() {
            self.mark("reach: a generic interface has two conformances on one type");
        }
        self.mut_self_funcs = (program.functions.iter().enumerate())
            .filter(|(_, f)| {
                f.owner.is_some() && f.params.first().is_some_and(|&p| f.locals[p.0].mutable)
            })
            .map(|(i, _)| i)
            .collect();
        self.generic_blocks = (program.functions.iter().enumerate())
            .filter(|(_, f)| f.owner_params > 0 && f.name.contains('<'))
            .map(|(i, _)| i)
            .collect();
        // The functions of the typed tree are the source's in order, then the prelude's.
        assert!(
            program.prelude.funcs >= self.signatures.len(),
            "the typed tree should hold every function the source writes"
        );
        self.user_funcs = program.prelude.funcs;
        self.type_name_funcs = Self::prelude_type_name_funcs(program, self.user_funcs);
        self.bounds_of = vec![Vec::new(); program.functions.len()];
        for (at, (name, bounds)) in self.signatures.iter().enumerate() {
            let function = &program.functions[at];
            assert_eq!(function.name.rsplit('.').next(), Some(name.as_str()));
            self.bounds_of[at].clone_from(bounds);
        }
        // The prelude's bodies are not walked: they are no generated code.
        for (at, function) in program.functions[..self.user_funcs].iter().enumerate() {
            self.tir_bounds.clone_from(&self.bounds_of[at]);
            self.mark(match function.inlining {
                tir::Inlining::Default => "tir::Inlining::Default",
                tir::Inlining::Always => "tir::Inlining::Always",
                tir::Inlining::Never => "tir::Inlining::Never",
            });
            self.printed_params.clear();
            self.compared_params.clear();
            self.ty(function.ret);
            let fn_name = function.name.rsplit('.').next().unwrap_or(&function.name);
            for local in &function.locals {
                self.ty(local.ty);
                self.stored(local.ty);
                self.mark_open_int_let(fn_name, local);
            }
            self.tir_block(&function.body);
        }
        // `$entry` is appended after the prelude; walk it so `MainFailed` is recorded.
        if let Some(entry_id) = program.entry {
            self.tir_bounds.clear();
            self.tir_block(&program.functions[entry_id.0].body);
        }
    }

    /// Marks `OPEN_INT_LET` when `local` came from an untyped `Int` `let` and settled to `u8`.
    fn mark_open_int_let(&mut self, fn_name: &str, local: &tir::Local) {
        if local.ty == Type::U8
            && let Some(local_name) = &local.name
            && self
                .open_ints
                .contains(&(fn_name.to_string(), local_name.clone()))
        {
            self.mark(OPEN_INT_LET);
        }
    }

    /// Whether a call of the function `func` gives a type argument to a bound of its own
    /// parameter that the type meets through a conformance of a block with bounds.
    fn meets_conditional_bound(&self, func: usize, types: &[Type]) -> bool {
        let Some(bounds) = self.bounded.get(&self.function_names[func]) else {
            return false;
        };
        types.iter().zip(bounds).any(|(ty, bounds)| {
            let name = match ty.kind() {
                TypeKind::Struct(id, _) => &self.struct_names[id.0],
                TypeKind::Enum(id, _) => &self.enum_names[id.0],
                _ => return false,
            };
            bounds
                .iter()
                .any(|bound| self.conditional.contains(&(name.clone(), bound.clone())))
        })
    }

    /// Records an enum `id` of two variants, one with no payload and one with one field. The
    /// field's storage has a spare value: it is a box, or a `char`, `bool` or pointer type. This
    /// rule is a subset of codegen's `option_shape`, which also accepts an enum or optional
    /// field with a niche. Thus the walker can miss such an enum, but it never marks an enum
    /// that codegen lays out tagged.
    fn option_shaped(&mut self, id: usize, e: &tir::Enum) {
        let [first, second] = e.variants.as_slice() else {
            return;
        };
        let (([field], empty) | (empty, [field])) =
            (first.fields.as_slice(), second.fields.as_slice())
        else {
            return;
        };
        let niche = if field.boxed {
            !matches!(field.ty.kind(), TypeKind::Optional(_))
        } else {
            matches!(
                field.ty.kind(),
                TypeKind::Char | TypeKind::Bool | TypeKind::String | TypeKind::Array(_)
            )
        };
        if !empty.is_empty() || !niche {
            return;
        }
        self.mark("reach: an `Option`-shaped enum has a niche");
        if field.boxed
            && field
                .ty
                .inline_type()
                .and_then(tir::Inline::enum_id)
                .is_some_and(|held| held.0 == id)
        {
            self.mark("reach: an `Option`-shaped enum holds itself");
        }
    }

    /// Marks the function being walked as one that prints and compares the type parameter `ty`,
    /// once it has done both.
    fn both_param(&mut self, ty: Type) {
        if self.printed_params.contains(&ty) && self.compared_params.contains(&ty) {
            self.mark("reach: one function prints and compares a type parameter");
        }
    }

    /// Records the optionals with a niche that a local of `ty` holds, itself or as its elements.
    fn stored(&mut self, mut ty: Type) {
        while let TypeKind::Array(element) = ty.kind() {
            ty = element;
        }
        let TypeKind::Optional(payload) = ty.kind() else {
            return;
        };
        match payload.kind() {
            TypeKind::Char => self.mark("reach: a `char?` is stored"),
            TypeKind::Bool => self.mark("reach: a `bool?` is stored"),
            TypeKind::Enum(..) => self.mark("reach: an optional of an enum is stored"),
            TypeKind::Optional(inner)
                if matches!(inner.kind(), TypeKind::Char | TypeKind::Bool) =>
            {
                self.mark("reach: an optional of an optional of `char` or `bool` is stored");
            }
            _ => {}
        }
    }

    /// Records `ty`'s kind, and the kinds inside it.
    fn ty(&mut self, ty: Type) {
        let (key, inner) = match ty.kind() {
            TypeKind::Int(int) => {
                self.mark("types::TypeKind::Int");
                self.mark(&format!("types::TypeKind::Int({})", int.name()));
                return;
            }
            TypeKind::Float(float) => {
                self.mark("types::TypeKind::Float");
                self.mark(&format!("types::TypeKind::Float({})", float.name()));
                return;
            }
            TypeKind::Bool => ("types::TypeKind::Bool", None),
            TypeKind::Char => ("types::TypeKind::Char", None),
            TypeKind::String => ("types::TypeKind::String", None),
            TypeKind::Function(params, ret, _) => {
                self.mark("types::TypeKind::Function");
                for &param in params.get() {
                    self.ty(param);
                }
                self.ty(ret);
                return;
            }
            TypeKind::Unit => ("types::TypeKind::Unit", None),
            TypeKind::Never => ("types::TypeKind::Never", None),
            TypeKind::Struct(..) => ("types::TypeKind::Struct", None),
            TypeKind::Enum(..) => ("types::TypeKind::Enum", None),
            TypeKind::Param(..) => ("types::TypeKind::Param", None),
            TypeKind::Array(element) => ("types::TypeKind::Array", Some(element)),
            TypeKind::Optional(inner) => ("types::TypeKind::Optional", Some(inner)),
            TypeKind::Assoc(base, ..) => ("types::TypeKind::Assoc", Some(base)),
            TypeKind::Any(..) => ("types::TypeKind::Any", None),
            TypeKind::Infer(_) => {
                unreachable!("the checker's write_back should leave no inference variable")
            }
        };
        self.mark(key);
        if let Some(inner) = inner {
            self.ty(inner);
        }
    }

    fn receiver(&mut self, variant: &str, receiver: &tir::Expr) {
        let kind = kind_name(receiver.ty);
        self.mark(&format!("{variant} on {kind}"));
    }

    #[expect(
        clippy::too_many_lines,
        reason = "collects every move-only REACH flag in one pass over the program"
    )]
    fn mark_move_only(&mut self, program: &mut tir::Program) {
        let has_no_copy = program.structs.iter().any(|s| s.move_only);
        if has_no_copy {
            self.mark("reach: a move-only struct conforms to NoCopy");
        }
        let mut moved_local = false;
        let mut moved_field = false;
        let mut has_move_param = false;
        let mut has_move_self = false;
        let mut has_pop = false;
        let mut has_is_empty = false;
        let mut has_if_let = false;
        let mut has_for = false;
        let mut has_let_else = false;
        let mut has_match = false;
        let mut has_exchange = false;
        let mut branch_move = false;
        let mut loop_move_reassign = false;

        let structs = &program.structs;
        let enums = &program.enums;
        let funcs = &mut program.functions;
        let func_names: Vec<String> = funcs.iter().map(|f| f.name.clone()).collect();
        let is_mo =
            |ty: Type| ty.is_move_only(|id| structs[id.0].move_only, |id| enums[id.0].move_only);
        for func in funcs {
            let skip_self = usize::from(func.owner.is_some());
            if func.move_params.iter().skip(skip_self).any(|&m| m) {
                has_move_param = true;
            }
            if func.owner.is_some() && func.is_move_param(0) {
                has_move_self = true;
            }
            let mut exprs = Vec::new();
            func.body.exprs(&mut exprs);
            for expr in &exprs {
                match &expr.kind {
                    tir::ExprKind::Move { operand } => match operand.kind {
                        tir::ExprKind::Local(_) => moved_local = true,
                        tir::ExprKind::StructField { .. } => moved_field = true,
                        _ => {}
                    },
                    tir::ExprKind::Pop { .. } if is_mo(expr.ty) => has_pop = true,
                    tir::ExprKind::Equal {
                        negated: false,
                        lhs,
                        rhs,
                    } if matches!(rhs.kind, tir::ExprKind::Int(0))
                        && matches!(&lhs.kind, tir::ExprKind::Len(arr) if is_mo(arr.ty)) =>
                    {
                        has_is_empty = true;
                    }
                    tir::ExprKind::MutCall { call, muts, .. } => {
                        if let tir::ExprKind::Call { func: callee, .. } = &call.kind
                            && func_names[callee.0].starts_with("exchange")
                            && muts.first().is_some_and(|p| is_mo(p.read.ty))
                        {
                            has_exchange = true;
                        }
                    }
                    tir::ExprKind::IfSome {
                        scrutinee, origin, ..
                    } if matches!(origin.as_ref(), tir::IfSomeOrigin::IfLet)
                        && is_mo(scrutinee.ty) =>
                    {
                        has_if_let = true;
                    }
                    tir::ExprKind::Match { scrutinee, .. } if is_mo(scrutinee.ty) => {
                        has_match = true;
                    }
                    tir::ExprKind::If {
                        clauses,
                        then_block,
                        else_block,
                        ..
                    } => {
                        if clauses.iter().any(|c| c.is_let() && is_mo(c.expr().ty)) {
                            has_if_let = true;
                        }
                        let mut sub = Vec::new();
                        then_block.exprs(&mut sub);
                        if let Some(eb) = else_block {
                            eb.exprs(&mut sub);
                        }
                        if sub
                            .iter()
                            .any(|e| matches!(e.kind, tir::ExprKind::Move { .. }))
                        {
                            branch_move = true;
                        }
                    }
                    tir::ExprKind::Loop { body, .. } => {
                        let mut sub = Vec::new();
                        body.exprs(&mut sub);
                        let moved = sub
                            .iter()
                            .any(|e| matches!(e.kind, tir::ExprKind::Move { .. }));
                        let reassigned = body.stmts.iter().any(
                            |s| matches!(s, tir::Stmt::Assign { value, .. } if is_mo(value.ty)),
                        );
                        if moved && reassigned {
                            loop_move_reassign = true;
                        }
                    }
                    _ => {}
                }
            }
            func.body.each_stmt_mut(&mut |stmt| match stmt {
                tir::Stmt::ForArray { iterable, .. } if is_mo(iterable.ty) => has_for = true,
                tir::Stmt::LetElse { scrutinee, .. } if is_mo(scrutinee.ty) => {
                    has_let_else = true;
                }
                tir::Stmt::Let { .. }
                | tir::Stmt::Assign { .. }
                | tir::Stmt::Append { .. }
                | tir::Stmt::Push { .. }
                | tir::Stmt::Compound { .. }
                | tir::Stmt::ForArray { .. }
                | tir::Stmt::ForIter { .. }
                | tir::Stmt::LetElse { .. }
                | tir::Stmt::Expr(_) => {}
            });
        }
        if moved_local && moved_field {
            self.mark("reach: a move expression moves a local and a field");
        }
        if has_move_param && has_move_self {
            self.mark("reach: a move parameter and a move self method consume a value");
        }
        if has_pop && has_is_empty {
            self.mark("reach: a move-only array uses pop and is_empty");
        }
        if has_if_let && has_for && has_let_else && has_match {
            self.mark("reach: a move-only read binding uses if let, for, let else and match");
        }
        if has_exchange {
            self.mark("reach: a move-only value swaps through exchange");
        }
        if branch_move && loop_move_reassign {
            self.mark("reach: a move-only value moves inside a branch and reassigns in a loop");
        }
    }

    fn mark_safe_chains(&mut self, structs: &[tir::Struct], function: &mut tir::Function) {
        let locals = &function.locals;
        let mut exprs = Vec::new();
        function.body.exprs(&mut exprs);
        for expr in exprs {
            if let tir::ExprKind::MutCall {
                call,
                safe: Some(safe),
                ..
            } = &expr.kind
                && let Some((ty, true, is_struct, boxed_some, _)) =
                    safe_place_flags(structs, locals, &safe.place)
            {
                if is_struct || matches!(ty.kind(), TypeKind::Struct(..)) {
                    self.mark("reach: a `mut self` call through `?.` on a struct");
                }
                if boxed_some {
                    self.mark("reach: a `mut self` call through `?.` on a boxed optional");
                }
                if matches!(
                    &call.kind,
                    tir::ExprKind::DynCall { modes, .. }
                        if modes.first() == Some(&tir::DynArgMode::Mut)
                ) {
                    self.mark("reach: a `mut self` call through `?.` on `(any K)?`");
                }
            }
        }
        function.body.each_stmt_mut(&mut |stmt| match stmt {
            tir::Stmt::Assign { place, .. } => {
                if let Some((_, true, is_struct, boxed_some, _)) =
                    safe_place_flags(structs, locals, place)
                {
                    if is_struct {
                        self.mark("reach: a write through `?.` on a struct");
                    }
                    if boxed_some {
                        self.mark("reach: a write through `?.` on a boxed optional");
                    }
                }
            }
            tir::Stmt::Compound { place, .. } => {
                if let Some((_, true, is_struct, boxed_some, _)) =
                    safe_place_flags(structs, locals, place)
                {
                    if is_struct {
                        self.mark("reach: a compound write through `?.` on a struct");
                    }
                    if boxed_some {
                        self.mark("reach: a compound write through `?.` on a boxed optional");
                    }
                }
            }
            tir::Stmt::Let { .. }
            | tir::Stmt::Expr(_)
            | tir::Stmt::Append { .. }
            | tir::Stmt::Push { .. }
            | tir::Stmt::LetElse { .. }
            | tir::Stmt::ForArray { .. }
            | tir::Stmt::ForIter { .. } => {}
        });
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one arm per `tir::Stmt` variant with reach marks"
    )]
    fn tir_block(&mut self, block: &tir::Block) {
        self.ty(block.ty);
        for stmt in &block.stmts {
            match stmt {
                tir::Stmt::Let { init, .. } => {
                    self.mark("tir::Stmt::Let");
                    self.tir_expr(init, Parent::Other);
                }
                tir::Stmt::Assign { place, value, .. } => {
                    self.mark("tir::Stmt::Assign");
                    if self.any_mut_back != Some(value.ty)
                        && !matches!(place, tir::Place::Local(_))
                        && self.holds_class(value.ty, &mut Vec::new())
                    {
                        self.heap_classes
                            .push(format!("an assignment at byte {}", value.span.start()));
                    }
                    // A non-empty literal adds chars for certain.
                    if matches!(place, tir::Place::Local(_))
                        && let tir::ExprKind::Concat { rhs, .. } = &value.kind
                        && matches!(&rhs.kind, tir::ExprKind::Str(text) if !text.is_empty())
                        && self.adds.contains(&value.span.start())
                    {
                        self.mark("reach: a `+=` adds chars to a string local");
                    }
                    if matches!(place, tir::Place::Local(_))
                        && !matches!(value.ty.kind(), TypeKind::Array(_))
                        && self.assigns.contains(&value.span.start())
                    {
                        self.mark("reach: a plain `=` to a local that is not an array");
                    }
                    self.struct_depth(place);
                    self.place(place);
                    self.tir_expr(value, Parent::Other);
                }
                tir::Stmt::Append { place, value, .. } => {
                    self.mark("tir::Stmt::Append");
                    // `+=` and `a.f = a.f + e` both give an `Append`.
                    if matches!(place, tir::Place::StructField { .. }) && value.ty == Type::STRING {
                        self.mark("reach: a `string` field appends to itself");
                    }
                    self.struct_depth(place);
                    self.place(place);
                    self.tir_expr(value, Parent::Other);
                }
                tir::Stmt::Push { place, value, .. } => {
                    self.mark("tir::Stmt::Push");
                    self.struct_depth(place);
                    // `Some` is outermost: it takes the array out of the optional that the
                    // place after it stores.
                    if let tir::Place::Some(base) = place {
                        match **base {
                            tir::Place::Index { .. } => {
                                self.mark("reach: `?.push` follows an index");
                            }
                            tir::Place::Local(_)
                            | tir::Place::Some(_)
                            | tir::Place::StructField { .. } => {}
                        }
                    }
                    self.place(place);
                    self.tir_expr(value, Parent::Other);
                }
                tir::Stmt::Compound { place, value, .. } => {
                    self.mark("tir::Stmt::Compound");
                    self.struct_depth(place);
                    self.place(place);
                    self.tir_expr(value, Parent::Other);
                }
                tir::Stmt::LetElse {
                    scrutinee,
                    test,
                    else_block,
                    ..
                } => {
                    self.mark("tir::Stmt::LetElse");
                    match scrutinee.ty.kind() {
                        TypeKind::Optional(_) => self.mark("let-else on Optional"),
                        TypeKind::Enum(id, _) => {
                            self.mark("let-else on Enum");
                            if Some(id.0) == self.result {
                                self.mark("let-else on Result");
                            }
                        }
                        // `check::pattern::let_value` owns the rule that the value is an
                        // optional or an enum.
                        _ => {}
                    }
                    self.tir_expr(scrutinee, Parent::Other);
                    match test {
                        tir::LetElseTest::Some { .. } => self.mark("tir::LetElseTest::Some"),
                        tir::LetElseTest::Match {
                            pattern, bindings, ..
                        } => {
                            self.mark("tir::LetElseTest::Match");
                            if matches!(pattern.kind, tir::PatternKind::Or(_))
                                && !bindings.is_empty()
                            {
                                self.mark("let-else alternatives bind");
                            }
                            self.tir_pattern(pattern);
                        }
                    }
                    self.tir_block(else_block);
                }
                tir::Stmt::ForArray { iterable, body, .. } => {
                    self.mark("tir::Stmt::ForArray");
                    self.tir_expr(iterable, Parent::Other);
                    self.tir_block(body);
                }
                tir::Stmt::ForIter { iterable, body, .. } => {
                    self.mark("tir::Stmt::ForIter");
                    self.tir_expr(iterable, Parent::Other);
                    self.tir_block(body);
                }
                tir::Stmt::Expr(e) => {
                    self.mark("tir::Stmt::Expr");
                    self.tir_expr(e, Parent::Discard);
                }
            }
        }
        if let Some(value) = &block.value {
            self.tir_expr(value, Parent::Other);
        }
    }

    /// Takes the types that the payloads of each enum and the fields of each struct hold.
    fn field_types(&mut self, program: &tir::Program) {
        self.payloads = program
            .enums
            .iter()
            .map(|e| {
                e.variants
                    .iter()
                    .flat_map(|v| v.fields.iter().map(|field| field.ty))
                    .collect()
            })
            .collect();
        self.struct_fields = program
            .structs
            .iter()
            .map(|s| s.fields.iter().map(|field| field.ty).collect())
            .collect();
        self.struct_links = (program.structs.iter())
            .map(|s| {
                (s.fields.iter().enumerate())
                    .filter_map(|(i, f)| f.boxed.then_some(i))
                    .collect()
            })
            .collect();
    }

    /// Whether a value of `ty` may hold a class object, where `seen` are the enums and structs
    /// looked into. A type parameter of a generic body may stand for a class.
    fn holds_class(&self, ty: Type, seen: &mut Vec<tir::Inline>) -> bool {
        match ty.kind() {
            TypeKind::Param(..) | TypeKind::Assoc(..) | TypeKind::Any(..) => true,
            TypeKind::Array(inner) | TypeKind::Optional(inner) => self.holds_class(inner, seen),
            TypeKind::Struct(id, args) => {
                !seen.contains(&tir::Inline::Struct(id)) && {
                    seen.push(tir::Inline::Struct(id));
                    let args = args.get();
                    self.struct_fields[id.0]
                        .iter()
                        .any(|field| self.holds_class(field.subst(args), seen))
                }
            }
            TypeKind::Enum(id, args) => {
                !seen.contains(&tir::Inline::Enum(id)) && {
                    seen.push(tir::Inline::Enum(id));
                    // A payload names the enum's parameters, which its arguments stand for.
                    let args = args.get();
                    self.payloads[id.0]
                        .iter()
                        .any(|field| self.holds_class(field.subst(args), seen))
                }
            }
            TypeKind::Int(_)
            | TypeKind::Float(_)
            | TypeKind::Bool
            | TypeKind::Char
            | TypeKind::String
            | TypeKind::Unit
            | TypeKind::Never
            | TypeKind::Function(..) => false,
            TypeKind::Infer(_) => {
                unreachable!("the checker's write_back should leave no inference variable")
            }
        }
    }

    /// Whether a value of `ty` may hold an optional, as its element or in a payload: its text
    /// can then write `None` inside a group. `seen` are the enums and structs looked into.
    fn holds_optional(&self, ty: Type, seen: &mut Vec<tir::Inline>) -> bool {
        match ty.kind() {
            TypeKind::Optional(_) => true,
            TypeKind::Array(inner) => self.holds_optional(inner, seen),
            TypeKind::Struct(id, args) => {
                !seen.contains(&tir::Inline::Struct(id)) && {
                    seen.push(tir::Inline::Struct(id));
                    let args = args.get();
                    self.struct_fields[id.0]
                        .iter()
                        .any(|field| self.holds_optional(field.subst(args), seen))
                }
            }
            TypeKind::Enum(id, args) => {
                !seen.contains(&tir::Inline::Enum(id)) && {
                    seen.push(tir::Inline::Enum(id));
                    let args = args.get();
                    self.payloads[id.0]
                        .iter()
                        .any(|field| self.holds_optional(field.subst(args), seen))
                }
            }
            TypeKind::Param(..)
            | TypeKind::Assoc(..)
            | TypeKind::Any(..)
            | TypeKind::Function(..)
            | TypeKind::Int(_)
            | TypeKind::Float(_)
            | TypeKind::Bool
            | TypeKind::Char
            | TypeKind::String
            | TypeKind::Unit
            | TypeKind::Never => false,
            TypeKind::Infer(_) => {
                unreachable!("the checker's write_back should leave no inference variable")
            }
        }
    }

    fn place(&mut self, place: &tir::Place) {
        match place {
            tir::Place::Local(_) => self.mark("tir::Place::Local"),
            tir::Place::Index { base, index } => {
                self.mark("tir::Place::Index");
                self.place(base);
                self.tir_expr(index, Parent::Other);
            }
            tir::Place::Some(base) => {
                self.mark("tir::Place::Some");
                self.place(base);
            }
            tir::Place::StructField { base, .. } => {
                self.mark("tir::Place::StructField");
                self.place(base);
            }
        }
    }

    /// Marks the operands of `e`, a binary `lhs op rhs`, that are not literals: on the right, of
    /// arithmetic or a compound assignment of `f64`s or `i64`s; on the left, of arithmetic of
    /// `i64`s or `u8`s. A loop's own step, a constant's arithmetic, and the `depth - 1` of a
    /// call in a function, none of them a choice of `arithmetic`, are left out.
    fn operands(&mut self, e: &tir::Expr, lhs: &tir::Expr, rhs: &tir::Expr) {
        let text = |operand: &tir::Expr| &self.source[operand.span.start()..operand.span.end()];
        let written = self.arithmetic.contains(&e.span.start()) && text(e) != "depth - 1";
        let (left, right) = (!literal(text(lhs)), !literal(text(rhs)));
        if written || self.compounds.contains(&e.span.start()) {
            match e.ty.kind() {
                TypeKind::Float(FloatType::F64) => {
                    self.f64_rights[usize::from(right)] += 1;
                    if right {
                        self.mark(
                            "reach: `f64` arithmetic or `op=` takes a right operand that is not a literal",
                        );
                    }
                }
                TypeKind::Int(IntType::I64) if right => self.mark(
                    "reach: `i64` arithmetic or `op=` takes a right operand that is not a literal",
                ),
                TypeKind::Int(_)
                | TypeKind::Float(FloatType::F32)
                | TypeKind::Bool
                | TypeKind::Char
                | TypeKind::String
                | TypeKind::Unit
                | TypeKind::Never
                | TypeKind::Array(_)
                | TypeKind::Optional(_)
                | TypeKind::Struct(..)
                | TypeKind::Enum(..)
                | TypeKind::Param(..)
                | TypeKind::Assoc(..)
                | TypeKind::Function(..)
                | TypeKind::Any(..) => {}
                TypeKind::Infer(_) => {
                    unreachable!("the checker's write_back should leave no inference variable")
                }
            }
        }
        if written && left && matches!(e.ty.kind(), TypeKind::Int(IntType::I64 | IntType::U8)) {
            self.mark("reach: `i64` or `u8` arithmetic takes a left operand that is not a literal");
        }
    }

    fn tir_exprs(&mut self, exprs: &[tir::Expr]) {
        for e in exprs {
            self.tir_expr(e, Parent::Other);
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one arm per node kind, so the walk reads in one place"
    )]
    fn tir_expr(&mut self, e: &tir::Expr, parent: Parent) {
        self.ty(e.ty);
        match &e.kind {
            tir::ExprKind::Int(_) => self.mark("tir::ExprKind::Int"),
            tir::ExprKind::Float(_) => self.mark("tir::ExprKind::Float"),
            tir::ExprKind::Bool(_) => self.mark("tir::ExprKind::Bool"),
            tir::ExprKind::Char(_) => self.mark("tir::ExprKind::Char"),
            tir::ExprKind::ByteStr(_) => self.mark("tir::ExprKind::ByteStr"),
            tir::ExprKind::Str(_) => self.mark("tir::ExprKind::Str"),
            tir::ExprKind::None => self.mark("tir::ExprKind::None"),
            tir::ExprKind::Unit => self.mark("tir::ExprKind::Unit"),
            tir::ExprKind::Local(_) => self.mark("tir::ExprKind::Local"),
            tir::ExprKind::Call { func, types, args } => {
                self.mark("tir::ExprKind::Call");
                // An operator on a class or an enum with a written conformance is a call of its
                // method.
                if func.0 >= self.user_funcs {
                    let raw = self.function_names[func.0].as_str();
                    let key = self.raw_prelude_keys[func.0]
                        .clone()
                        .unwrap_or_else(|| format!("prelude method {raw}"));
                    let is_array_iter = raw == "[T].iter";
                    let has_type_name = self.type_name_funcs.contains(&func.0);
                    self.mark(&key);
                    if is_array_iter {
                        self.mark("types::Head::Array");
                    }
                    if has_type_name {
                        self.mark("tir::ExprKind::TypeName");
                    }
                }
                let name = &self.function_names[func.0];
                let (operator, contains) = (
                    matches!(name.rsplit('.').next(), Some("eq" | "less")),
                    func.0 >= self.user_funcs && name.ends_with(".contains"),
                );
                if operator {
                    self.mark("reach: an operator calls a written `eq` or `less`");
                }
                // The prelude's `contains` compares with `==`: on a type parameter, it needs
                // the bound.
                if contains
                    && matches!(args[0].ty.kind(), TypeKind::Array(element) if element.has_param())
                {
                    self.mark("reach: an operator runs on a bounded type parameter");
                }
                if self.generic_blocks.contains(&func.0) {
                    self.mark("reach: a generic `extend` block is called");
                }
                if self.meets_conditional_bound(func.0, types.get()) {
                    self.mark("reach: a conditional conformance holds through a bound");
                }
                if self.picked.contains(&func.0) {
                    self.mark("reach: an expected type picks a conformance");
                }
                if types
                    .get()
                    .iter()
                    .any(|t| matches!(t.kind(), TypeKind::Optional(_)))
                {
                    self.mark("reach: an optional is a type argument");
                }
                if args.is_empty()
                    && types
                        .get()
                        .iter()
                        .any(|t| matches!(t.kind(), TypeKind::Any(..)))
                {
                    self.mark(
                        "reach: a call with no arguments takes an `any` type argument from its context",
                    );
                }
                self.tir_exprs(args);
            }
            tir::ExprKind::InterfaceCall {
                interface,
                iargs,
                args,
                ..
            } => {
                self.mark("tir::ExprKind::InterfaceCall");
                // The bounds of the receiver's type parameter name the interface, or one that
                // inherits it. A receiver that is no type parameter has no bounds here.
                let name = &self.interface_names[interface.0];
                let direct = |bound: &String| bound.split('<').next() == Some(name.as_str());
                if let Some(&TypeKind::Param(_, at)) =
                    iargs.get().first().map(|t| t.kind()).as_ref()
                    && let Some(bounds) = self.tir_bounds.get(at as usize)
                    && !bounds.iter().any(direct)
                {
                    self.mark("reach: a call goes through an inherited bound");
                }
                self.tir_exprs(args);
            }
            tir::ExprKind::Struct { id, args } => {
                self.mark("tir::ExprKind::Struct");
                // The link of a struct on a cycle holds a `Some` of a struct.
                let linked = self.struct_links[id.0].iter().any(|&i| {
                    matches!(&args[i].kind, tir::ExprKind::Wrap(inner)
                        if matches!(inner.ty.kind(), TypeKind::Struct(..)))
                });
                if linked {
                    self.mark("reach: a box of a struct holds a value");
                }
                self.tir_exprs(args);
            }
            tir::ExprKind::StructField { base, .. } => {
                self.mark("tir::ExprKind::StructField");
                self.tir_expr(base, Parent::Other);
            }
            tir::ExprKind::Variant { args, .. } => {
                self.mark("tir::ExprKind::Variant");
                self.tir_exprs(args);
            }
            tir::ExprKind::Wrap(inner) => {
                self.mark("tir::ExprKind::Wrap");
                self.tir_expr(inner, Parent::Other);
            }
            tir::ExprKind::ToAny(inner) => {
                self.mark("tir::ExprKind::ToAny");
                self.tir_expr(inner, Parent::Other);
            }
            // Only `mono` makes it; `built` marks it.
            tir::ExprKind::DynCall { args, .. } => self.tir_exprs(args),
            tir::ExprKind::FuncRef { func: _, types: _ } => {
                self.mark("tir::ExprKind::FuncRef");
            }
            tir::ExprKind::Closure {
                func: _,
                types: _,
                captures: _,
            } => {
                self.mark("tir::ExprKind::Closure");
            }
            tir::ExprKind::CallValue {
                callee,
                args,
                modes: _,
            } => {
                self.mark("tir::ExprKind::CallValue");
                self.tir_expr(callee, Parent::Other);
                self.tir_exprs(args);
            }
            tir::ExprKind::Convert { operand, wrapping } => {
                self.mark("tir::ExprKind::Convert");
                // A conversion that can fail gives an optional.
                let to = if let TypeKind::Optional(to) = e.ty.kind() {
                    to
                } else {
                    e.ty
                };
                let (from, to) = (kind_name(operand.ty), kind_name(to));
                if *wrapping {
                    self.mark("tir::ExprKind::Convert wrapping");
                    self.mark(&format!(
                        "tir::ExprKind::Convert wrapping from {from} to {to}"
                    ));
                } else {
                    self.mark(&format!("tir::ExprKind::Convert from {from} to {to}"));
                }
                self.tir_expr(operand, Parent::Other);
            }
            tir::ExprKind::Print { stream, operand } => {
                self.mark("tir::ExprKind::Print");
                self.mark(match stream {
                    tir::Stream::Stdout => "tir::Stream::Stdout",
                    tir::Stream::Stderr => "tir::Stream::Stderr",
                });
                if is_compound(operand.ty) {
                    self.mark("reach: `print` writes a compound value");
                }
                if matches!(operand.ty.kind(), TypeKind::Optional(_)) {
                    self.mark("reach: a top-level optional is printed");
                }
                if matches!(operand.ty.kind(), TypeKind::Param(..)) {
                    self.printed_params.insert(operand.ty);
                    self.both_param(operand.ty);
                }
                self.tir_expr(operand, Parent::Other);
            }
            tir::ExprKind::Dbg { operand, .. } => {
                self.mark("tir::ExprKind::Dbg");
                self.tir_expr(operand, Parent::Other);
            }
            tir::ExprKind::Assert { kind, message, .. } => {
                self.mark("tir::ExprKind::Assert");
                self.mark("prelude assert");
                match kind {
                    tir::AssertKind::Bool(cond) => {
                        self.mark("tir::AssertKind::Bool");
                        self.tir_expr(cond, Parent::Other);
                    }
                    tir::AssertKind::Compare {
                        op,
                        dispatch,
                        lhs,
                        rhs,
                    } => {
                        self.mark("tir::AssertKind::Compare");
                        let op_key = match op {
                            tir::AssertCompareOp::Eq => "tir::AssertCompareOp::Eq",
                            tir::AssertCompareOp::Ne => "tir::AssertCompareOp::Ne",
                            tir::AssertCompareOp::Lt => "tir::AssertCompareOp::Lt",
                            tir::AssertCompareOp::Le => "tir::AssertCompareOp::Le",
                            tir::AssertCompareOp::Gt => "tir::AssertCompareOp::Gt",
                            tir::AssertCompareOp::Ge => "tir::AssertCompareOp::Ge",
                        };
                        self.mark(op_key);
                        let disp_key = match dispatch {
                            tir::AssertCompareDispatch::Generated => {
                                "tir::AssertCompareDispatch::Generated"
                            }
                            tir::AssertCompareDispatch::NonePresence { .. } => {
                                "tir::AssertCompareDispatch::NonePresence"
                            }
                            tir::AssertCompareDispatch::Method { .. } => {
                                "tir::AssertCompareDispatch::Method"
                            }
                        };
                        self.mark(disp_key);
                        self.tir_expr(lhs, Parent::Other);
                        self.tir_expr(rhs, Parent::Other);
                    }
                }
                if let Some(message) = message {
                    self.tir_expr(message, Parent::Other);
                }
            }
            tir::ExprKind::Panic(message) => {
                self.mark("tir::ExprKind::Panic");
                self.tir_expr(message, Parent::Other);
            }
            tir::ExprKind::ReadLine => self.mark("tir::ExprKind::ReadLine"),
            tir::ExprKind::MainFailed { lines, left_out } => {
                self.mark("tir::ExprKind::MainFailed");
                self.tir_expr(lines, Parent::Other);
                self.tir_expr(left_out, Parent::Other);
            }
            tir::ExprKind::TypeName(_) => self.mark("tir::ExprKind::TypeName"),
            tir::ExprKind::ArrayLit(elements) => {
                self.mark("tir::ExprKind::ArrayLit");
                self.tir_exprs(elements);
            }
            tir::ExprKind::ArrayFill { value, len } => {
                self.mark("tir::ExprKind::ArrayFill");
                self.tir_expr(value, Parent::Other);
                self.tir_expr(len, Parent::Other);
            }
            tir::ExprKind::Index { base, index } => {
                self.mark("tir::ExprKind::Index");
                self.tir_expr(base, Parent::Other);
                self.tir_expr(index, Parent::Other);
            }
            tir::ExprKind::Slice {
                base,
                start,
                end,
                safe,
                ..
            } => {
                self.mark("tir::ExprKind::Slice");
                self.receiver(
                    if *safe {
                        "tir::ExprKind::Slice safe"
                    } else {
                        "tir::ExprKind::Slice"
                    },
                    base,
                );
                self.tir_expr(base, Parent::Other);
                for bound in start.iter().chain(end) {
                    self.tir_expr(bound, Parent::Other);
                }
            }
            tir::ExprKind::Len(base) => self.receiver_call("tir::ExprKind::Len", base),
            tir::ExprKind::Chars(base) => self.receiver_call("tir::ExprKind::Chars", base),
            tir::ExprKind::Bytes(base) => self.receiver_call("tir::ExprKind::Bytes", base),
            tir::ExprKind::ToBytes { value, endian } => {
                self.mark("tir::ExprKind::ToBytes");
                self.mark(&format!("tir::Endian::{endian:?}"));
                self.receiver("tir::ExprKind::ToBytes", value);
                if value.ty.is_float()
                    && (inexact(value)
                        || matches!(value.kind, tir::ExprKind::Float(x) if x.is_nan()))
                {
                    self.leaks
                        .push(format!("ToBytes at byte {}", e.span.start()));
                }
                self.tir_expr(value, Parent::Other);
            }
            tir::ExprKind::FromBytes {
                bytes,
                target,
                endian,
            } => {
                self.mark("tir::ExprKind::FromBytes");
                self.mark(&format!("tir::Endian::{endian:?}"));
                self.mark(&format!(
                    "tir::ExprKind::FromBytes on {}",
                    kind_name(target.ty())
                ));
                self.tir_expr(bytes, Parent::Other);
            }
            tir::ExprKind::Words(base) => self.receiver_call("tir::ExprKind::Words", base),
            tir::ExprKind::Lines(base) => self.receiver_call("tir::ExprKind::Lines", base),
            tir::ExprKind::File { args, .. } => {
                for arg in args {
                    self.tir_expr(arg, Parent::Other);
                }
            }
            tir::ExprKind::FromChars(base) => {
                self.receiver_call("tir::ExprKind::FromChars", base);
            }
            tir::ExprKind::Math { op, operands } => self.math(e, *op, operands, parent),
            tir::ExprKind::Unary { op, operand } => {
                self.mark("tir::ExprKind::Unary");
                self.mark(match op {
                    ast::UnaryOp::Neg => "ast::UnaryOp::Neg",
                    ast::UnaryOp::Not => "ast::UnaryOp::Not",
                    ast::UnaryOp::BitNot => "ast::UnaryOp::BitNot",
                });
                self.tir_expr(operand, Parent::Other);
            }
            tir::ExprKind::Move { operand } => {
                self.mark("tir::ExprKind::Move");
                self.tir_expr(operand, Parent::Other);
            }
            tir::ExprKind::Pop { place, .. } => {
                self.mark("tir::ExprKind::Pop");
                self.place(place);
            }
            tir::ExprKind::Binary { op, lhs, rhs, .. } => {
                self.mark("tir::ExprKind::Binary");
                let op_name = match op {
                    tir::BinaryOp::Add => "tir::BinaryOp::Add",
                    tir::BinaryOp::AddUnchecked => "tir::BinaryOp::AddUnchecked",
                    tir::BinaryOp::Sub => "tir::BinaryOp::Sub",
                    tir::BinaryOp::Mul => "tir::BinaryOp::Mul",
                    tir::BinaryOp::Div => "tir::BinaryOp::Div",
                    tir::BinaryOp::Rem => "tir::BinaryOp::Rem",
                    tir::BinaryOp::And => "tir::BinaryOp::And",
                    tir::BinaryOp::Or => "tir::BinaryOp::Or",
                    tir::BinaryOp::BitAnd => "tir::BinaryOp::BitAnd",
                    tir::BinaryOp::BitOr => "tir::BinaryOp::BitOr",
                    tir::BinaryOp::BitXor => "tir::BinaryOp::BitXor",
                    tir::BinaryOp::Shl => "tir::BinaryOp::Shl",
                    tir::BinaryOp::ShlUnchecked => "tir::BinaryOp::ShlUnchecked",
                    tir::BinaryOp::Shr => "tir::BinaryOp::Shr",
                    tir::BinaryOp::ShrUnchecked => "tir::BinaryOp::ShrUnchecked",
                    tir::BinaryOp::ShrZero => "tir::BinaryOp::ShrZero",
                    tir::BinaryOp::ShrZeroUnchecked => "tir::BinaryOp::ShrZeroUnchecked",
                };
                self.mark(op_name);
                if matches!(op, tir::BinaryOp::ShrZero | tir::BinaryOp::ShrZeroUnchecked) {
                    self.receiver(op_name, lhs);
                }
                self.operands(e, lhs, rhs);
                self.tir_expr(lhs, Parent::Other);
                self.tir_expr(rhs, Parent::Other);
            }
            tir::ExprKind::Interpolate { parts, formats } => {
                self.mark("tir::ExprKind::Interpolate");
                // The checked tree: a `#` row stays for a part of a type parameter, which `mono`
                // decides for each type argument, and for a part of a compound type.
                for format in formats.iter().filter(|format| format.pretty) {
                    let ty = parts[format.part].ty;
                    if matches!(ty.kind(), TypeKind::Param(..) | TypeKind::Assoc(..)) {
                        self.mark("reach: a `#` part of a type parameter keeps its row");
                    }
                    if is_compound(ty) {
                        self.mark("reach: a `#` part of a compound type keeps its row");
                    }
                }
                if parts.iter().any(|part| is_compound(part.ty)) {
                    self.mark("reach: an interpolation writes a compound part");
                }
                // The checker keeps no row of `#` for a class, so the part's start tells. The one
                // fixed `{[1, 2]:#}` of `language_bounds` is no part that a rule writes.
                for part in parts {
                    let fixed = &self.source[part.span.range()] == "[1, 2]";
                    if fixed || !self.pretty_parts.contains(&part.span.start()) {
                        continue;
                    }
                    match part.ty.kind() {
                        TypeKind::Array(_) => self.mark("reach: a `#` part is an array"),
                        TypeKind::Enum(..) => self.mark("reach: a `#` part is an enum value"),
                        _ => {}
                    }
                    if self.holds_optional(part.ty, &mut Vec::new()) {
                        self.mark("reach: a `#` part holds an optional");
                    }
                }
                // A call of `to_string` on a type whose `Display` the compiler writes is an
                // interpolation of one part, with the span of the call. The tree has no other
                // mark of it, so the key reads the text of the span: `generated_display` must keep
                // the span of the call, or the key never fires and the REACH table fails.
                let call = matches!((&parts[..], &formats[..]), ([_], []))
                    && self.source[e.span.range()].ends_with(".to_string()");
                if call {
                    self.mark("reach: `to_string` runs on a generated `Display`");
                }
                // `"{x}"` and `x.to_string()` have the same tree, so the text tells them apart.
                if parts
                    .iter()
                    .any(|part| matches!(part.ty.kind(), TypeKind::Optional(_)))
                {
                    self.mark(if call {
                        "reach: an optional is printed through `.to_string()`"
                    } else {
                        "reach: a top-level optional is interpolated"
                    });
                }
                self.tir_exprs(parts);
            }
            tir::ExprKind::Concat { lhs, rhs } => {
                self.mark("tir::ExprKind::Concat");
                self.tir_expr(lhs, Parent::Other);
                self.tir_expr(rhs, Parent::Other);
            }
            tir::ExprKind::Compare { operands, .. } => {
                self.mark("tir::ExprKind::Compare");
                if operands.first().is_some_and(|first| first.ty.has_param()) {
                    self.mark("reach: an operator runs on a bounded type parameter");
                }
                self.tir_exprs(operands);
            }
            tir::ExprKind::Equal { lhs, rhs, .. } => {
                self.mark("tir::ExprKind::Equal");
                // `x == None` on a `T?` calls nothing and needs no bound.
                if lhs.ty.has_param()
                    && !matches!(lhs.kind, tir::ExprKind::None)
                    && !matches!(rhs.kind, tir::ExprKind::None)
                {
                    self.mark("reach: an operator runs on a bounded type parameter");
                }
                if matches!(lhs.ty.kind(), TypeKind::Param(..)) {
                    self.compared_params.insert(lhs.ty);
                    self.both_param(lhs.ty);
                }
                self.tir_expr(lhs, Parent::Other);
                self.tir_expr(rhs, Parent::Other);
            }
            tir::ExprKind::If {
                clauses,
                then_block,
                else_block,
                ..
            } => {
                self.mark("tir::ExprKind::If");
                for clause in clauses {
                    match clause {
                        tir::CondClause::Cond { .. } => self.mark("tir::CondClause::Cond"),
                        tir::CondClause::LetSome { .. } => self.mark("tir::CondClause::LetSome"),
                        tir::CondClause::LetPattern { .. } => {
                            self.mark("tir::CondClause::LetPattern");
                        }
                    }
                    if clause.is_let() {
                        self.some_value(clause.expr());
                    }
                    self.tir_expr(clause.expr(), Parent::Other);
                }
                self.tir_block(then_block);
                if let Some(block) = else_block {
                    self.tir_block(block);
                }
            }
            tir::ExprKind::IfSome {
                origin,
                scrutinee,
                then_block,
                else_block,
                ..
            } => {
                self.mark("tir::ExprKind::IfSome");
                match **origin {
                    tir::IfSomeOrigin::IfLet => self.mark("tir::IfSomeOrigin::IfLet"),
                    tir::IfSomeOrigin::Coalesce => self.mark("tir::IfSomeOrigin::Coalesce"),
                    tir::IfSomeOrigin::SafeAccess { .. } => {
                        self.mark("tir::IfSomeOrigin::SafeAccess");
                    }
                }
                // Only a `??` starts where its scrutinee does, but for the `(`s around it: an
                // `if let` starts at `if`, and a `?.` on an optional of an optional is an error
                // (E0062).
                let before = &self.source[e.span.start()..scrutinee.span.start()];
                if before.chars().all(|c| c == '(')
                    && matches!(scrutinee.ty.kind(), TypeKind::Optional(inner) if matches!(inner.kind(), TypeKind::Optional(_)))
                {
                    self.mark("reach: `??` on an optional of an optional");
                }
                self.some_value(scrutinee);
                self.tir_expr(scrutinee, Parent::Other);
                self.tir_block(then_block);
                if let Some(block) = else_block {
                    self.tir_block(block);
                }
            }
            tir::ExprKind::Is { scrutinee, .. } => {
                self.mark("tir::ExprKind::Is");
                self.tir_expr(scrutinee, Parent::Other);
            }
            tir::ExprKind::Match {
                scrutinee, arms, ..
            } => {
                self.mark("tir::ExprKind::Match");
                if matches!(scrutinee.ty.kind(), TypeKind::Enum(id, _) if Some(id.0) == self.result)
                {
                    self.mark("reach: a `match` on a `Result`");
                    if self.tries.contains(&e.span.start()) {
                        self.mark("reach: `?` on a `Result`");
                    }
                    if self.coalesces.contains(&e.span.start()) {
                        self.mark("reach: `??` on a `Result`");
                    }
                }
                if matches!(scrutinee.ty.kind(), TypeKind::Optional(_))
                    && self.tries.contains(&e.span.start())
                {
                    self.mark("reach: `?` on an optional");
                }
                self.some_value(scrutinee);
                self.tir_expr(scrutinee, Parent::Other);
                if let TypeKind::Optional(payload) = scrutinee.ty.kind() {
                    if let TypeKind::Optional(_) = payload.kind() {
                        self.mark("reach: a `match` on an optional of an optional");
                    }
                    // An `if let` lowers to a `match` whose `_` arm has the span of its pattern.
                    let first = arms.first().map(|arm| arm.pattern.span);
                    let covers = arms.iter().enumerate().any(|(i, arm)| {
                        matches!(
                            arm.pattern.kind,
                            tir::PatternKind::Wild | tir::PatternKind::Bind(_)
                        ) && (i == 0 || Some(arm.pattern.span) != first)
                    });
                    if covers {
                        self.mark(
                            "reach: a binding or `_` covers a whole optional in a `match` arm",
                        );
                    }
                }
                for arm in arms {
                    self.tir_pattern(&arm.pattern);
                    if let Some(guard) = &arm.guard {
                        self.tir_expr(guard, Parent::Other);
                    }
                    self.tir_block(&arm.body);
                }
            }
            tir::ExprKind::Loop { body, .. } => {
                self.mark("tir::ExprKind::Loop");
                self.tir_block(body);
            }
            tir::ExprKind::Break { value, .. } => {
                self.mark("tir::ExprKind::Break");
                if let Some(value) = value {
                    self.tir_expr(value, Parent::Other);
                }
            }
            tir::ExprKind::Continue { .. } => self.mark("tir::ExprKind::Continue"),
            tir::ExprKind::Return(value) => {
                self.mark("tir::ExprKind::Return");
                if let Some(value) = value {
                    self.tir_expr(value, Parent::Other);
                }
            }
            tir::ExprKind::Block(block) => {
                self.mark("tir::ExprKind::Block");
                self.tir_block(block);
            }
            tir::ExprKind::MutCall {
                call,
                muts,
                back,
                apart,
                safe,
            } => {
                self.mark("tir::ExprKind::MutCall");
                if let Some(safe) = safe {
                    self.place(&safe.place);
                    self.tir_block(&safe.lets);
                }
                let roots: Vec<_> = muts.iter().filter_map(|m| root_local(&m.read)).collect();
                if roots
                    .iter()
                    .enumerate()
                    .any(|(i, r)| roots[..i].contains(r))
                {
                    self.mark("reach: two `mut` arguments have one root local");
                }
                if !apart.is_empty() {
                    self.mark("reach: two `mut` arguments on one array with run-time indexes");
                }
                for m in muts {
                    for stmt in &m.setup {
                        let block = tir::Block {
                            stmts: vec![stmt.clone()],
                            value: None,
                            ty: Type::UNIT,
                        };
                        self.tir_block(&block);
                    }
                    if m.mode.is_take() && self.through_box(&m.read) {
                        self.mark("reach: a `mut` argument through a box");
                    }
                    if let tir::ExprKind::Index { base, .. } = &m.read.kind {
                        if matches!(base.kind, tir::ExprKind::StructField { .. }) {
                            self.mark("reach: a `mut` argument names an element of an array field");
                            if expr_struct_depth(base) >= 2 {
                                self.mark(
                                    "reach: a `mut` argument names an element of an array field at depth 2",
                                );
                            }
                        } else if m.mode.is_take()
                            && matches!(base.kind, tir::ExprKind::Index { .. })
                        {
                            self.mark("reach: a `mut` argument names an element of an element");
                        }
                    }
                    self.tir_expr(&m.read, Parent::Other);
                }
                self.mut_self_call(call, muts);
                self.tir_expr(call, Parent::Other);
                // A no-argument `mut self` call through `any` stores back the same receiver value,
                // so it cannot introduce a new class reference cycle.
                let was = self.any_mut_back;
                self.any_mut_back = match (&call.kind, muts.first()) {
                    (tir::ExprKind::InterfaceCall { args, .. }, Some(part))
                        if args.len() == 1
                            && matches!(part.read.ty.kind(), TypeKind::Any(..))
                            && matches!(args[0].kind, tir::ExprKind::Local(temp) if temp == part.temp) =>
                    {
                        Some(part.read.ty)
                    }
                    _ => None,
                };
                self.tir_block(back);
                self.any_mut_back = was;
            }
        }
    }

    /// Marks a `mut self` call: a call of a method that takes `mut self`, or of a requirement,
    /// whose receiver is its first `mut` part. The key of a bound is for a requirement. One key is
    /// for a `mut` argument, and the others are for the kind of place that the receiver is. The
    /// call reads the temporary of the part where the receiver stands. A call of a function with a
    /// `mut` first parameter, such as `exchange`, has the same shape, and is none of these.
    fn mut_self_call(&mut self, call: &tir::Expr, muts: &[tir::MutArg]) {
        let (args, through_bound) = match &call.kind {
            tir::ExprKind::Call { func, args, .. } if self.mut_self_funcs.contains(&func.0) => {
                (args, false)
            }
            tir::ExprKind::InterfaceCall { args, .. } => (args, true),
            _ => return,
        };
        let (Some(receiver), Some(part)) = (args.first(), muts.first()) else {
            return;
        };
        if !matches!(receiver.kind, tir::ExprKind::Local(temp) if temp == part.temp) {
            return;
        }
        if through_bound && !matches!(part.read.ty.kind(), TypeKind::Any(..)) {
            self.mark("reach: a `mut self` call through a bound");
        }
        // A direct call with a `mut` argument reaches the receiver forms of E0171, and the parts
        // that mono's `plain_receiver` keeps.
        if !through_bound && muts.len() > 1 {
            self.mark("reach: a `mut self` call with a `mut` argument");
        }
        let held = |base: &tir::Expr| matches!(base.kind, tir::ExprKind::StructField { .. });
        self.mut_self_places.insert(match &part.read.kind {
            tir::ExprKind::Index { base, .. } if held(base) => "an element of a field",
            tir::ExprKind::Index { .. } => "an element",
            tir::ExprKind::StructField { .. } => "a field",
            tir::ExprKind::Local(_) => "a local",
            _ => return,
        });
        if self.mut_self_places.len() == 4 {
            self.mark(
                "reach: a `mut self` call on a local, a field, an element and an element of a field",
            );
        }
    }

    /// Whether `e` reads through a boxed field of a struct.
    fn through_box(&self, e: &tir::Expr) -> bool {
        match &e.kind {
            tir::ExprKind::StructField { base, index } => {
                let boxed = matches!(base.ty.kind(), TypeKind::Struct(id, _) if self.struct_links[id.0].contains(index));
                boxed || self.through_box(base)
            }
            tir::ExprKind::Index { base, .. } => self.through_box(base),
            _ => false,
        }
    }

    /// Marks a write to a field of a struct at depth 2 or 3: that many struct fields on the
    /// path of `place`.
    fn struct_depth(&mut self, place: &tir::Place) {
        let mut depth = 0;
        let mut at = place;
        loop {
            match at {
                tir::Place::StructField { base, .. } => {
                    depth += 1;
                    at = base;
                }
                tir::Place::Index { base, .. } | tir::Place::Some(base) => at = base,
                tir::Place::Local(_) => break,
            }
        }
        if depth >= 2 {
            self.mark("reach: a field of a struct is written at depth 2");
        }
        if depth >= 3 {
            self.mark("reach: a field of a struct is written at depth 3");
        }
    }

    fn receiver_call(&mut self, variant: &str, base: &tir::Expr) {
        self.mark(variant);
        self.receiver(variant, base);
        self.tir_expr(base, Parent::Other);
    }

    /// A `Math` node, and decision 11: a libm result goes only into another libm method, a
    /// classification or a discarded `let _`, and a classification of one only into a `let _`.
    fn math(&mut self, e: &tir::Expr, op: tir::MathOp, operands: &[tir::Expr], parent: Parent) {
        self.mark("tir::ExprKind::Math");
        let name = format!("tir::MathOp::{op:?}");
        self.mark(&name);
        if op == tir::MathOp::FromBits {
            self.receiver(&name, e);
        } else {
            self.receiver(&name, &operands[0]);
        }
        let own = kind(op);
        let leaks = match own {
            Parent::Libm => !matches!(parent, Parent::Libm | Parent::Classify | Parent::Discard),
            Parent::Classify => inexact(&operands[0]) && parent != Parent::Discard,
            Parent::Discard | Parent::Other => {
                op == tir::MathOp::ToBits
                    && (inexact(&operands[0])
                        || matches!(operands[0].kind, tir::ExprKind::Float(x) if x.is_nan()))
            }
        };
        if leaks {
            self.leaks
                .push(format!("{op:?} at byte {}", e.span.start()));
        }
        for operand in operands {
            self.tir_expr(operand, own);
        }
    }

    fn tir_pattern(&mut self, pattern: &tir::Pattern) {
        match &pattern.kind {
            tir::PatternKind::Wild => self.mark("tir::PatternKind::Wild"),
            tir::PatternKind::Bind(_) => self.mark("tir::PatternKind::Bind"),
            tir::PatternKind::Variant { fields, .. } => {
                self.mark("tir::PatternKind::Variant");
                for field in fields {
                    self.tir_pattern(field);
                }
            }
            tir::PatternKind::Bool(_) => self.mark("tir::PatternKind::Bool"),
            tir::PatternKind::Range { .. } => self.mark("tir::PatternKind::Range"),
            tir::PatternKind::Str(_) => self.mark("tir::PatternKind::Str"),
            tir::PatternKind::Or(alternatives) => {
                self.mark("tir::PatternKind::Or");
                for alternative in alternatives {
                    self.tir_pattern(alternative);
                }
            }
            tir::PatternKind::Some(inner) => {
                self.mark("tir::PatternKind::Some");
                // The checker gives the `Some` it writes out the span of the pattern inside.
                if inner.span == pattern.span {
                    self.mark(
                        "reach: a variant, literal or range pattern stands at an optional position",
                    );
                }
                self.tir_pattern(inner);
            }
            tir::PatternKind::None => self.mark("tir::PatternKind::None"),
        }
    }
}

/// A type's kind, as `RECEIVERS` and `crate::number::CONVERSIONS` write it.
fn kind_name(ty: Type) -> &'static str {
    match ty.kind() {
        TypeKind::Int(int) => match int {
            IntType::I8 => "I8",
            IntType::I16 => "I16",
            IntType::I32 => "I32",
            IntType::I64 => "I64",
            IntType::U8 => "U8",
            IntType::U16 => "U16",
            IntType::U32 => "U32",
            IntType::U64 => "U64",
        },
        TypeKind::Float(float) => match float {
            FloatType::F32 => "F32",
            FloatType::F64 => "F64",
        },
        TypeKind::Bool => "Bool",
        TypeKind::Char => "Char",
        TypeKind::String => "String",
        TypeKind::Unit => "Unit",
        TypeKind::Never => "Never",
        TypeKind::Struct(..) => "Struct",
        TypeKind::Enum(..) => "Enum",
        TypeKind::Param(..) => "Param",
        TypeKind::Array(_) => "Array",
        TypeKind::Optional(_) => "Optional",
        TypeKind::Assoc(..) => "Assoc",
        TypeKind::Any(..) => "Any",
        TypeKind::Function(..) => "Function",
        TypeKind::Infer(_) => {
            unreachable!("the checker's write_back should leave no inference variable")
        }
    }
}

/// The value of an integer literal, negated or not.
fn int(e: &ast::Expr) -> Option<i128> {
    if let ast::ExprKind::Int {
        magnitude,
        negative,
        ..
    } = &e.kind
    {
        ast::signed_int(*magnitude, *negative)
    } else if let ast::ExprKind::Unary {
        op: ast::UnaryOp::Neg,
        operand,
    } = &e.kind
    {
        int(operand).map(|n| -n)
    } else {
        None
    }
}

/// The length of an array literal, or of a fill of a literal length.
fn array_len(e: &ast::Expr) -> Option<i128> {
    if let ast::ExprKind::ArrayLit(elements) = &e.kind {
        i128::try_from(elements.len()).ok()
    } else if let ast::ExprKind::ByteStr(bs) = &e.kind {
        i128::try_from(bs.len()).ok()
    } else if let ast::ExprKind::ArrayFill { len, .. } = &e.kind {
        int(len)
    } else if let ast::ExprKind::Block(block) = &e.kind {
        // A block's value is its last statement.
        array_len(tail(block)?)
    } else {
        None
    }
}

/// The local at the root of a place that `e` reads.
fn root_local(e: &tir::Expr) -> Option<tir::LocalId> {
    match &e.kind {
        tir::ExprKind::Local(id) => Some(*id),
        tir::ExprKind::Index { base, .. } => root_local(base),
        _ => None,
    }
}

/// The expression `block` holds, if it holds only that.
fn alone(block: &ast::Block) -> Option<&ast::Expr> {
    tail(block).filter(|_| block.stmts.len() == 1)
}

/// The expression `block` ends with, if it ends with one.
fn tail(block: &ast::Block) -> Option<&ast::Expr> {
    if let ast::StmtKind::Expr(e) = &block.stmts.last()?.kind {
        Some(e)
    } else {
        None
    }
}

/// Whether the parameters or the return type of `f` is `Self` or holds it.
fn names_self_in(f: &ast::Function) -> bool {
    (f.params.iter().map(|p| &p.ty))
        .chain(&f.ret)
        .any(names_self)
}

/// Whether `ty` is `Self` or holds it.
fn names_self(ty: &ast::TypeExpr) -> bool {
    match &ty.kind {
        ast::TypeKind::SelfType => true,
        ast::TypeKind::Array(element) | ast::TypeKind::Any(element) => names_self(element),
        ast::TypeKind::Applied(applied) => applied.args.iter().any(names_self),
        ast::TypeKind::Member { base, .. } => names_self(base),
        ast::TypeKind::Result { ok, errs } => {
            names_self(ok) || errs.iter().any(|(err, _)| names_self(err))
        }
        ast::TypeKind::Function { params, ret } => {
            params.iter().any(|param| names_self(&param.ty)) || names_self(ret)
        }
        ast::TypeKind::Name(_) => false,
    }
}

/// The names of the items `pick` selects, with their type parameters, that have any.
fn generic_names<'a>(
    program: &'a ast::Program,
    pick: impl Fn(&'a ast::Item) -> Option<(&'a ast::Ident, &'a Vec<ast::TypeParam>)>,
) -> FxHashSet<String> {
    program
        .items
        .iter()
        .filter_map(pick)
        .filter(|(_, params)| !params.is_empty())
        .map(|(name, _)| name.name.as_str().to_string())
        .collect()
}

/// The enum a variant is built from, `E` of `E.V` and of `E<A>.V`.
fn enum_name(receiver: &ast::Expr) -> Option<&str> {
    match &receiver.kind {
        ast::ExprKind::Applied { name, .. } => Some(name.name.as_str()),
        _ => name(receiver),
    }
}

/// Collects every `p.len() > k` guard joined by `&&` in `cond`.
fn length_guards(cond: &ast::Expr, out: &mut Vec<(String, i128)>) {
    match &cond.kind {
        ast::ExprKind::Binary {
            op: ast::BinaryOp::And,
            lhs,
            rhs,
            op_span: _,
        } => {
            length_guards(lhs, out);
            length_guards(rhs, out);
        }
        ast::ExprKind::Compare { operands, ops, .. } => {
            if let ([len, bound], [ast::CompareOp::Gt]) = (&operands[..], &ops[..])
                && let (Some(target), Some(k)) = (length_guard_target(len), int(bound))
            {
                out.push((target, k));
            }
        }
        _ => {}
    }
}

/// The place `p` of `p.len()`.
fn length_guard_target(e: &ast::Expr) -> Option<String> {
    let ast::ExprKind::MethodCall {
        receiver,
        method,
        args,
        ..
    } = &e.kind
    else {
        return None;
    };
    (method.name.as_str() == "len" && args.is_empty()).then_some(())?;
    place_text(receiver)
}

/// The text of a place made of a name or `self`, fields and literal indexes.
fn place_text(e: &ast::Expr) -> Option<String> {
    match &e.kind {
        ast::ExprKind::Name(name) => Some(name.as_str().to_string()),
        // The receiver of a method that takes `mut self` is a place.
        ast::ExprKind::SelfValue => Some("self".to_string()),
        ast::ExprKind::Field {
            base,
            name,
            safe: false,
        } => Some(format!("{}.{}", place_text(base)?, name.name.as_str())),
        ast::ExprKind::Index { base, index } => {
            Some(format!("{}[{}]", place_text(base)?, int(index)?))
        }
        _ => None,
    }
}

/// How many struct fields lie on the path that `e` reads, through elements too.
fn expr_struct_depth(e: &tir::Expr) -> usize {
    match &e.kind {
        tir::ExprKind::StructField { base, .. } => 1 + expr_struct_depth(base),
        tir::ExprKind::Index { base, .. } => expr_struct_depth(base),
        // Any other read starts a new path: a local, a call or a class field.
        _ => 0,
    }
}

/// The names of the type aliases of `program`.
fn alias_names(program: &ast::Program) -> FxHashSet<String> {
    let aliases = program.items.iter().filter_map(|item| match item {
        ast::Item::Alias(alias) => Some(alias.name.name.as_str().to_string()),
        _ => None,
    });
    aliases.collect()
}

/// The name `e` is, if it is one.
fn name(e: &ast::Expr) -> Option<&str> {
    if let ast::ExprKind::Name(name) = &e.kind {
        Some(name.as_str())
    } else {
        None
    }
}

/// The `n` of `let mut c = n`, if `before` is that, of the counter `counted`.
fn counter(before: Option<&ast::Stmt>, counted: Option<&str>) -> Option<i128> {
    if let Some(ast::StmtKind::Let {
        mutable: Some(_),
        name: let_name,
        init,
        ..
    }) = before.map(|stmt| &stmt.kind)
        && Some(let_name.name.as_str()) == counted
    {
        int(init)
    } else {
        None
    }
}

/// Whether `stmt` is `c -= 1` of the counter `counted`.
fn steps(stmt: Option<&ast::Stmt>, counted: Option<&str>) -> bool {
    stmt.is_some_and(|stmt| {
        matches!(&stmt.kind, ast::StmtKind::CompoundAssign {
            op: ast::BinaryOp::Sub,
            target,
            value,
            ..
        } if counted.is_some() && name(target) == counted && int(value) == Some(1))
    })
}

/// Whether `stmt` never finishes: a jump, or an `if` whose every branch ends in one.
fn jumps(stmt: &ast::Stmt) -> bool {
    let ends = |block: &ast::Block| block.stmts.last().is_some_and(jumps);
    if stmt.is_jump() {
        return true;
    }
    let ast::StmtKind::Expr(e) = &stmt.kind else {
        return false;
    };
    if let ast::ExprKind::If {
        then_block,
        else_block,
        ..
    } = &e.kind
    {
        ends(then_block) && else_block.as_ref().is_some_and(ends)
    } else {
        matches!(&e.kind, ast::ExprKind::Todo { .. })
            || matches!(&e.kind, ast::ExprKind::Call { callee, .. } if callee.name.as_str() == "panic")
    }
}

/// Where a typed expression's value goes, as decision 11 sees it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Parent {
    /// A discarded statement, `let _ = e`.
    Discard,
    /// An operand of a libm method.
    Libm,
    /// The operand of `is_nan`, `is_finite` or `is_infinite`.
    Classify,
    Other,
}

/// Whether `text`, an operand's source, is a literal: a number, negative or not, in parentheses
/// or not, or a `u8` written `(u8(n) ?? n)`.
fn literal(text: &str) -> bool {
    let number =
        |t: &str| t.starts_with(|c: char| c.is_ascii_digit()) && !t.contains([' ', '(', ')']);
    let text = text.trim_start_matches('(').trim_end_matches(')');
    let text = text.strip_prefix('-').unwrap_or(text);
    number(text)
        || text
            .strip_prefix("u8(")
            .and_then(|t| t.split_once(") ?? "))
            .is_some_and(|(a, b)| number(a) && number(b))
}

/// What a method's operands are to it.
fn kind(op: tir::MathOp) -> Parent {
    match op {
        tir::MathOp::Sin
        | tir::MathOp::Cos
        | tir::MathOp::Tan
        | tir::MathOp::Asin
        | tir::MathOp::Acos
        | tir::MathOp::Atan
        | tir::MathOp::Atan2
        | tir::MathOp::Exp
        | tir::MathOp::Ln
        | tir::MathOp::Log10
        | tir::MathOp::Log2
        | tir::MathOp::Pow
        | tir::MathOp::Hypot => Parent::Libm,
        tir::MathOp::IsNan | tir::MathOp::IsFinite | tir::MathOp::IsInfinite => Parent::Classify,
        tir::MathOp::Abs
        | tir::MathOp::Sqrt
        | tir::MathOp::Floor
        | tir::MathOp::Ceil
        | tir::MathOp::Trunc
        | tir::MathOp::Round
        | tir::MathOp::Min
        | tir::MathOp::Max
        | tir::MathOp::Clamp
        | tir::MathOp::CountOnes
        | tir::MathOp::LeadingZeros
        | tir::MathOp::TrailingZeros
        | tir::MathOp::RotateLeft
        | tir::MathOp::RotateRight
        | tir::MathOp::WrappingAdd
        | tir::MathOp::WrappingSub
        | tir::MathOp::WrappingMul
        | tir::MathOp::CheckedAdd
        | tir::MathOp::CheckedSub
        | tir::MathOp::CheckedMul
        | tir::MathOp::CheckedDiv
        | tir::MathOp::CheckedRem
        | tir::MathOp::CheckedShl
        | tir::MathOp::CheckedShr
        | tir::MathOp::CheckedNeg
        | tir::MathOp::CheckedAbs
        | tir::MathOp::SaturatingAdd
        | tir::MathOp::SaturatingSub
        | tir::MathOp::SaturatingMul
        | tir::MathOp::SaturatingNeg
        | tir::MathOp::SaturatingAbs
        | tir::MathOp::WrappingNeg
        | tir::MathOp::WrappingAbs
        | tir::MathOp::WrappingShl
        | tir::MathOp::WrappingShr
        | tir::MathOp::CountZeros
        | tir::MathOp::LeadingOnes
        | tir::MathOp::TrailingOnes
        | tir::MathOp::SwapBytes
        | tir::MathOp::ReverseBits
        | tir::MathOp::ToBits
        | tir::MathOp::FromBits => Parent::Other,
    }
}

/// Whether `e` is a libm result.
fn inexact(e: &tir::Expr) -> bool {
    matches!(&e.kind, tir::ExprKind::Math { op, .. } if kind(*op) == Parent::Libm)
}

/// What the programs of every seed hold. The walk reads the `least` seeds, and then more, up to
/// `SEARCH_SEEDS`, while `done` is false.
fn walk_until(least: u64, done: impl Fn(&Walk) -> bool) -> Walk {
    let mut walk = Walk::default();
    search_seeds(least, |n| {
        let generated = generate(&seed(n));
        walk.mut_lens = generated.mut_lens.into_iter().collect();
        walk.program(&generated.plain);
        done(&walk)
    });
    walk
}

/// Seeds whose programs `main` accepts and that once failed to check on the branch. In 33, the
/// context decided a call's type before its own arguments. Two hold a block argument with a
/// nested block. In 23, a type parameter of the caller has the name of the callee's. In 14, a loop
/// beside a hint breaks a `None`. In 3, a loop beside a hint breaks an optional that its form does
/// not show, such as `break ([o][0])`.
const ACCEPTED_SEEDS: &[u64] = &[
    75, 85, 87, 97, 118, 128, 226, 288, 313, 314, 356, 365, 379, 388, 404, 408, 423, 466, 494, 527,
    578, 580, 596, 667, 735, 745, 784, 788, 794, 903, 916, 995, 1012, 12023, 51950, 7138, 8193,
    8980, 9928, 15045, 18070, 23316, 24710, 26474, 30475, 34915, 37612, 42874, 48275, 53226, 53329,
    54407, 55756, 56810, 58720, 59300, 60727, 63829, 8907, 12203, 17382, 25403, 31220, 31305,
    43168, 46088, 54491, 57020, 57280, 59201, 59907, 60088, 34531, 43555, 50142,
];

/// GIVEN the program of each seed of `ACCEPTED_SEEDS`
/// WHEN the checker checks it
/// THEN it reports no error, as `main` does
#[test]
fn the_seeds_that_main_accepts_should_check_clean() {
    let red: Vec<String> = (ACCEPTED_SEEDS.iter())
        .filter_map(|&n| {
            let (_, diagnostics) = crate::front_end::checked(&generate(&seed(n)).plain);
            let errors: Vec<_> = (diagnostics.iter())
                .filter(|d| d.severity() == Severity::Error)
                .map(|d| (d.code(), d.span()))
                .collect();
            (!errors.is_empty()).then(|| format!("seed {n}: {errors:?}"))
        })
        .collect();
    assert!(
        red.is_empty(),
        "{} red seeds:\n{}",
        red.len(),
        red.join("\n")
    );
}

/// What the programs of the first `2 * SEEDS` seeds hold. Twice the `SEEDS`: a bare `Ok(..)` is
/// rare, and the seeds of the other tests shift it.
fn walk() -> Walk {
    walk_until(2 * SEEDS, |_| true)
}

/// Checks the programs of the seeds `from..from + 8` and instantiates them. One test for each
/// range, so that nextest runs the ranges in parallel and each fits its time budget; the eight
/// tests together take the `SEEDS` seeds that `seeds` gives.
fn check_and_instantiate(from: u64) {
    const _: () = assert!(SEEDS == 64, "add or drop a test of eight seeds");
    for data in (from..from + 8).map(seed) {
        let (_, program) = checked(&generate(&data).program);
        // In a debug build, `mono` asserts that no type parameter is left in what it gives.
        crate::mono::instantiate(program).unwrap_or_else(|found| panic!("{found:?}"));
    }
}

#[test]
fn the_programs_of_seeds_0_to_7_should_check_clean_and_instantiate() {
    check_and_instantiate(0);
}

#[test]
fn the_programs_of_seeds_8_to_15_should_check_clean_and_instantiate() {
    check_and_instantiate(8);
}

#[test]
fn the_programs_of_seeds_16_to_23_should_check_clean_and_instantiate() {
    check_and_instantiate(16);
}

#[test]
fn the_programs_of_seeds_24_to_31_should_check_clean_and_instantiate() {
    check_and_instantiate(24);
}

#[test]
fn the_programs_of_seeds_32_to_39_should_check_clean_and_instantiate() {
    check_and_instantiate(32);
}

#[test]
fn the_programs_of_seeds_40_to_47_should_check_clean_and_instantiate() {
    check_and_instantiate(40);
}

#[test]
fn the_programs_of_seeds_48_to_55_should_check_clean_and_instantiate() {
    check_and_instantiate(48);
}

#[test]
fn the_programs_of_seeds_56_to_63_should_check_clean_and_instantiate() {
    check_and_instantiate(56);
}

#[test]
#[should_panic(expected = "W0010 at 1:4")]
fn checked_should_reject_a_program_that_calls_itself_on_every_path() {
    checked("fn f() {\n    f()\n}\nfn main() {}\n");
}

#[test]
#[should_panic(expected = "W0011 at 2:11")]
fn checked_should_reject_a_loop_whose_condition_never_changes() {
    checked("fn f(n: i64) {\n    while n > 0 { print(n) }\n}\nfn main() {}\n");
}

/// A requirement type builds only the type it picks: one `RequirementType` for each ask, and the
/// value of a declared type, which `default` walks, only for an ask that picks a declared type.
/// The asks, the types built and the values built are those of `SEEDS` seeds and of twice as
/// many: the work grows with the asks, and no value is built for a type that is not picked.
#[test]
fn a_requirement_type_should_build_only_the_type_it_picks() {
    let work = |seeds_taken: u64| {
        super::item::REQUIREMENT_TYPES.set([0; 4]);
        for data in (0..seeds_taken).map(seed) {
            generate(&data);
        }
        super::item::REQUIREMENT_TYPES.get()
    };
    let (small, large) = (work(SEEDS), work(2 * SEEDS));
    for [asked, built, declared, defaulted] in [small, large] {
        assert!(asked > 0, "no seed asks for a requirement type");
        // Some ask picks a declared type, and some picks another.
        assert!(0 < declared && declared < asked, "{declared} of {asked}");
        assert_eq!(built, asked);
        assert_eq!(defaulted, declared);
    }
    assert!(
        large[0] > small[0] && large[2] > small[2],
        "{small:?} {large:?}"
    );
}

#[test]
fn every_short_input_checks_clean() {
    checked(&generate(&[]).program);
    for b in 0..=u8::MAX {
        checked(&generate(&[b]).program);
    }
}

/// The seeds that `search_seeds` reads, in order, when the construct first holds at `holds_at`.
fn searched(least: u64, holds_at: Option<u64>) -> (Vec<u64>, bool) {
    let mut read = Vec::new();
    let holds = search_seeds(least, |n| {
        read.push(n);
        holds_at.is_some_and(|at| n >= at)
    });
    (read, holds)
}

#[test]
fn the_seed_search_should_read_on_past_the_least_seeds_until_the_construct_holds() {
    let (read, holds) = searched(64, Some(100));
    assert_eq!(read, (0..=100).collect::<Vec<u64>>());
    assert!(holds);
}

#[test]
fn the_seed_search_should_read_the_least_seeds_when_the_first_seed_holds() {
    let (read, holds) = searched(64, Some(0));
    assert_eq!(read, (0..64).collect::<Vec<u64>>());
    assert!(holds);
}

#[test]
fn the_seed_search_should_stop_at_the_cap() {
    let (read, holds) = searched(64, None);
    assert_eq!(read, (0..SEARCH_SEEDS).collect::<Vec<u64>>());
    assert!(!holds);
}

#[test]
fn the_seed_search_should_read_all_least_seeds_when_least_passes_the_cap() {
    let (read, holds) = searched(2_048, None);
    assert_eq!(read, (0..2_048).collect::<Vec<u64>>());
    assert!(!holds);
}

#[test]
fn a_program_that_reads_past_its_input_should_check_clean() {
    // A program that calls `read_line` in more places than its stdin has lines can read past the
    // end, where `read_line` gives `None` (Review Focus 4), here one that keeps the optional
    // rather than replacing a `None` with `??` at once. Some seed writes one, and it checks.
    let mut past = None;
    search_seeds(0, |n| {
        let g = generate(&seed(n));
        let calls = g.program.matches("read_line()").count();
        if calls > g.stdin.lines().count() && calls > g.program.matches("read_line() ??").count() {
            past = Some(g.program);
        }
        past.is_some()
    });
    checked(&past.expect("some seed's program should read past its stdin"));
}

#[test]
fn every_variant_should_be_generated() {
    let universe = universe();
    let named: Vec<&str> = EXCLUDED.iter().map(|(key, _)| *key).collect();
    let unknown: Vec<&&str> = named
        .iter()
        .filter(|key| !universe.contains(**key))
        .collect();
    assert!(
        unknown.is_empty(),
        "EXCLUDED names what does not exist: {unknown:?}"
    );
    let absent = |seen: &FxHashSet<String>| -> Vec<&String> {
        (universe.iter())
            .filter(|key| !seen.contains(*key) && !named.contains(&key.as_str()))
            .collect()
    };
    let seen = walk_until(2 * SEEDS, |walk| absent(&walk.seen).is_empty()).seen;
    let mut missing = absent(&seen);
    missing.sort();
    assert!(
        missing.is_empty(),
        "no generated program holds: {missing:#?}"
    );
}

/// GIVEN the generator's fixed test seeds
/// WHEN each program and its rewritten copy are checked
/// THEN some seed holds an `@inline` function or method
/// AND the body of each `@inline` function or method holds at most one written call of any
/// `@inline` function or method (decision 15)
fn inline_bodies_should_call_at_most_one_inline_function(first: u64) -> (usize, usize) {
    const _: () = assert!(SEEDS == 64, "add or drop a test of 16 seeds");
    let mut inline_funcs = 0_usize;
    let mut inline_methods = 0_usize;
    for n in first..first + 16 {
        let g = generate(&seed(n));
        for (label, source) in [("program", &g.program), ("rewritten", &g.rewritten)] {
            let (_, tir) = checked(source);
            let mut exprs = Vec::new();
            for function in &tir.functions[..tir.prelude.funcs] {
                if function.inlining != tir::Inlining::Always {
                    continue;
                }
                if label == "program" {
                    if function.owner.is_some() {
                        inline_methods += 1;
                    } else {
                        inline_funcs += 1;
                    }
                }
                exprs.clear();
                function.body.exprs(&mut exprs);
                let calls = exprs
                    .iter()
                    .filter(|e| {
                        matches!(
                            e.kind,
                            tir::ExprKind::Call { func, .. }
                                if tir.functions[func.0].inlining == tir::Inlining::Always
                        )
                    })
                    .count();
                assert!(
                    calls <= 1,
                    "seed {n} ({label}): `@inline` `{}` holds {calls} calls to `@inline` functions",
                    function.name
                );
            }
        }
    }
    (inline_funcs, inline_methods)
}

#[test]
fn generated_inline_bodies_should_call_at_most_one_inline_function_in_the_first_seeds() {
    let (funcs, methods) = inline_bodies_should_call_at_most_one_inline_function(0);
    assert!(
        funcs > 0,
        "no generated program in 0..16 holds an `@inline` function"
    );
    assert!(
        methods > 0,
        "no generated program in 0..16 holds an `@inline` method"
    );
}

#[test]
fn generated_inline_bodies_should_call_at_most_one_inline_function_in_the_second_seeds() {
    let (funcs, methods) = inline_bodies_should_call_at_most_one_inline_function(16);
    assert!(
        funcs > 0,
        "no generated program in 16..32 holds an `@inline` function"
    );
    assert!(
        methods > 0,
        "no generated program in 16..32 holds an `@inline` method"
    );
}

#[test]
fn generated_inline_bodies_should_call_at_most_one_inline_function_in_the_third_seeds() {
    let (funcs, methods) = inline_bodies_should_call_at_most_one_inline_function(32);
    assert!(
        funcs > 0,
        "no generated program in 32..48 holds an `@inline` function"
    );
    assert!(
        methods > 0,
        "no generated program in 32..48 holds an `@inline` method"
    );
}

#[test]
fn generated_inline_bodies_should_call_at_most_one_inline_function_in_the_fourth_seeds() {
    let (funcs, methods) = inline_bodies_should_call_at_most_one_inline_function(48);
    assert!(
        funcs > 0,
        "no generated program in 48..64 holds an `@inline` function"
    );
    assert!(
        methods > 0,
        "no generated program in 48..64 holds an `@inline` method"
    );
}

/// GIVEN a program that holds each form of `let ... else` and of a jump after `??`
/// WHEN the walk reads it
/// THEN it marks each of `JUMPS`
#[test]
fn the_walk_should_mark_let_else_and_a_jump_after_coalesce() {
    let source = "enum Shape {
    Circle(f64)
    Rect(f64, f64)
    Dot
}

fn area(s: Shape) -> f64 {
    let Circle(r) = s else { return 0.0 }
    r
}

fn side(s: Shape) -> f64 {
    let Circle(r) | Shape.Rect(r, _) = s else { return 0.0 }
    r
}

fn first(o: i64?) -> i64 {
    let v = o else { panic(\"none\") }
    v
}

fn main() {
    let o: i64? = Some(1)
    let mut m = o else { return }
    m += 1
    outer: for i in 0..2 {
        let w = o else { if i == 0 { continue outer } else { break outer } }
        let u = o else { break }
        let z = o else { continue }
        print(w + u + z + (o ?? continue) + (o ?? break outer))
    }
    print(area(Shape.Rect(1.0, 1.0)) + side(Shape.Dot))
    print(first(o) + (o ?? return) + m)
}
";
    let mut walk = Walk::default();
    walk.program(source);
    for key in JUMPS {
        assert!(walk.seen.contains(*key), "the walk should mark {key}");
    }
}

/// GIVEN a program with a `mut self` method on a struct and on an enum
/// AND a requirement that a struct meets with `mut self` and a class with plain `self`
/// AND a call on a local, a field, an element, an element of a field, and through a bound
/// AND a call with a `mut` argument
/// WHEN the walk reads it
/// THEN it marks each key of `mut self`
/// AND a program that has a `mut self` method and calls `exchange` on each kind of place marks only
/// the key of the method
#[test]
fn the_walk_should_mark_each_key_of_mut_self() {
    let keys = [
        "reach: a `mut self` method on a struct",
        "reach: a `mut self` method on an enum",
        "reach: a `mut self` call on a local, a field, an element and an element of a field",
        "reach: a `mut self` requirement met by `mut self` and by plain `self`",
        "reach: a `mut self` call through a bound",
        "reach: a `mut self` call with a `mut` argument",
    ];
    let source = "interface Step {
    fn step(mut self)
}

struct Cell: Step {
    n: i64

    fn step(mut self) {
        self.n += 1
    }

    fn take(mut self, mut other: Cell) {
        self.n += other.n
        other.n = 0
    }
}

struct Plain: Step {
    n: i64

    fn step(self) {
        print(self.n)
    }
}

struct Row {
    c: Cell
    cs: [Cell]
}

enum Light {
    Red
    Green

    fn flip(mut self) {
        self = Light.Green
    }
}

fn twice<T: Step>(t: T) {
    let mut u = t
    u.step()
}

fn main() {
    let mut cell = Cell(n: 0)
    cell.step()
    let mut row = Row(c: Cell(n: 0), cs: [Cell(n: 1)])
    row.c.step()
    let mut cells = [Cell(n: 2)]
    cells[0].step()
    row.cs[0].step()
    let mut light = Light.Red
    light.flip()
    twice(cell)
    twice(Plain(n: 3))
    cell.take(mut row.c)
    print(cell.n + row.c.n + cells[0].n + row.cs[0].n)
    print(light == Light.Green)
}
";
    let mut walk = Walk::default();
    walk.program(source);
    for key in keys {
        assert!(walk.seen.contains(key), "the walk should mark {key}");
    }
    // `exchange` has the shape of a `mut self` call: its first argument is a `mut` part. The one
    // `mut self` call here is on a local and has no `mut` argument, so only the method key holds.
    let part = "struct Cell {
    n: i64

    fn step(mut self) {
        self.n += 1
    }
}

struct Row {
    c: Cell
    cs: [Cell]
}

fn main() {
    let mut cell = Cell(n: 0)
    let mut row = Row(c: Cell(n: 0), cs: [Cell(n: 1)])
    let mut cells = [Cell(n: 2)]
    cell.step()
    let _ = exchange(mut cell, Cell(n: 3))
    let _ = exchange(mut row.c, Cell(n: 3))
    let _ = exchange(mut cells[0], Cell(n: 3))
    let _ = exchange(mut row.cs[0], Cell(n: 3))
    print(cell.n + row.c.n + cells[0].n + row.cs[0].n)
}
";
    let mut walk = Walk::default();
    walk.program(part);
    let marked: Vec<&str> = keys
        .into_iter()
        .filter(|key| walk.seen.contains(*key))
        .collect();
    assert_eq!(
        marked,
        [keys[0]],
        "the keys of a program with one struct method"
    );
}

/// GIVEN a struct on a cycle with its link field and another optional struct field. WHEN only
/// the other field holds a value, and then when the link does. THEN the walk marks a filled box
/// only for the link.
#[test]
fn box_key_should_mark_only_a_filled_link() {
    let program = |args: &str| {
        format!(
            "struct In {{\n    n: i64\n}}\n\nstruct L {{\n    o: In?\n    next: L?\n}}\n\nfn main() {{\n    let l = L({args})\n    print(l.o?.n ?? 0)\n    print(l.next == None)\n}}\n"
        )
    };
    let key = "reach: a box of a struct holds a value";
    for (args, marked) in [
        ("o: In(n: 1), next: None", false),
        ("o: None, next: L(o: None, next: None)", true),
    ] {
        let mut walk = Walk::default();
        walk.program(&program(args));
        assert_eq!(
            walk.seen.contains(key),
            marked,
            "`L({args})` should mark it: {marked}"
        );
    }
}

/// What no generated program writes yet, the walk marks all the same: an `extend` block,
/// bounds, a member type, and a broken item of each new kind. Without
/// this, the walk's arms for them would never run until the generator writes them.
#[test]
fn the_ast_walk_should_mark_what_interfaces_and_extend_blocks_hold() {
    let src = "interface Shape<T: Same>: Named {\n    type Item: Same\n    fn area<U: Same>(self, x: U) -> Self\n    fn done(self)\n}\nstruct Box<T: Same> {}\nextend<T: Same> Stack<T> {\n    fn first(self, x: S.Item) {}\n}\ninterface Bad: {}\nextend C: {}\n";
    let parsed = parser::parse(lexer::lex(src).expect("the source should lex"), false);
    let mut walk = Walk::default();
    walk.ast(&parsed.program);
    for key in [
        "ast::Item::Interface",
        "ast::Item::Extend",
        "ast::TypeKind::SelfType",
        "ast::TypeKind::Member",
        "ast::BrokenKind::Interface",
        "ast::BrokenKind::Extend",
        "reach: an interface inherits another",
        "reach: an interface requirement names `Self`",
    ] {
        assert!(walk.seen.contains(key), "the walk should mark {key}");
    }
    // A conformance is a key of its own in a list and in a block.
    for (src, key) in [
        (
            "struct C: Named {}\n",
            "reach: a conformance is in a declaration list",
        ),
        (
            "enum E: Named {\n    A\n}\n",
            "reach: a conformance is in a declaration list",
        ),
        (
            "extend C: Named {}\n",
            "reach: a conformance is an `extend` block",
        ),
    ] {
        let parsed = parser::parse(lexer::lex(src).expect("the source should lex"), false);
        let mut walk = Walk::default();
        walk.ast(&parsed.program);
        assert!(
            walk.seen.contains(key),
            "the walk should mark {key} in {src}"
        );
    }
    // `Self` in a method is a key of its own for a class and for an enum.
    for (src, key) in [
        (
            "struct C {\n    fn f(self, x: Self) {}\n}\n",
            "reach: a struct method names `Self`",
        ),
        (
            "struct C {\n    fn f(self) -> [Self] {}\n}\n",
            "reach: a struct method names `Self`",
        ),
        (
            "enum E {\n    A\n    fn f(self, x: Self) {}\n}\n",
            "reach: an enum method names `Self`",
        ),
    ] {
        let parsed = parser::parse(lexer::lex(src).expect("the source should lex"), false);
        let mut walk = Walk::default();
        walk.ast(&parsed.program);
        assert!(
            walk.seen.contains(key),
            "the walk should mark {key} in {src}"
        );
    }
    // `Self` inside another type in a requirement is `Self` too.
    for src in [
        "interface I {\n    fn f(self, b: Box<Self>)\n}\n",
        "interface I {\n    fn f(self, x: Self.Item)\n}\n",
    ] {
        let parsed = parser::parse(lexer::lex(src).expect("the source should lex"), false);
        let mut walk = Walk::default();
        walk.ast(&parsed.program);
        assert!(
            walk.seen
                .contains("reach: an interface requirement names `Self`"),
            "the walk should find `Self` in {src}"
        );
    }
    // A bound is a type of its own: the only `?` in each source is on a bound, so the key shows
    // that the walk read it there.
    for src in [
        "struct Box<T: Same?> {}\n",
        "enum E<T: Same?> {\n    A\n}\n",
        "interface I<T: Same?> {}\n",
        "interface I {\n    type Item: Same?\n}\n",
        "interface I {\n    fn f<U: Same?>(self)\n}\n",
        "interface I: Same? {}\n",
        "struct C: Same? {}\n",
        "enum E: Same? {\n    A\n}\n",
        "extend C: Same? {}\n",
        "struct C: Source {\n    type Item = i64?\n}\n",
        "enum E: Source {\n    A\n    type Item = i64?\n}\n",
        "extend C: Source {\n    type Item = i64?\n}\n",
        "extend<T: Same?> Stack<T> {}\n",
        "fn f<T: Same?>() {}\n",
    ] {
        let parsed = parser::parse(lexer::lex(src).expect("the source should lex"), false);
        let mut walk = Walk::default();
        walk.ast(&parsed.program);
        assert!(
            walk.seen.contains("reach: a type has one `?` layer"),
            "the walk should read the bound in {src}"
        );
    }
}

/// A program may declare as many interfaces as `MAX_INTERFACES` and give one as many requirements
/// as `MAX_REQUIREMENTS`. `Pinned`, `Nest`, `AnyStep`, `Seen` and `Heard`, which `shapes` declares
/// at a fixed place, are not among them.
#[test]
fn generated_interfaces_should_reach_their_maxima() {
    let (mut most, mut requirements) = (0, 0);
    search_seeds(SEEDS, |n| {
        let program = parsed(&generate(&seed(n)).plain);
        let interfaces: Vec<&ast::Interface> = program
            .items
            .iter()
            .filter_map(|item| match item {
                ast::Item::Interface(interface)
                    if ![
                        "Pinned", "Nest", "AnyStep", "Seen", "Heard", "MvSeen", "ItGreet", "ItBox",
                    ]
                    .contains(&interface.name.name.as_str()) =>
                {
                    Some(interface)
                }
                _ => None,
            })
            .collect();
        most = most.max(interfaces.len());
        requirements = interfaces
            .iter()
            .map(|interface| interface.methods.len())
            .fold(requirements, usize::max);
        most == MAX_INTERFACES && requirements == MAX_REQUIREMENTS
    });
    assert_eq!(most, MAX_INTERFACES);
    assert_eq!(requirements, MAX_REQUIREMENTS);
}

/// A program may declare as many aliases as `MAX_ALIASES`. A plain alias names a value type, a
/// class or an enum, or a generic type, alone, in an array, in an optional or in two arrays. A
/// generic alias wraps its parameter in an array, in an optional or in two arrays, and a type is
/// written through each of them.
#[test]
fn generated_aliases_should_reach_every_shape() {
    let (mut most, mut plain, mut generic, mut used) = (
        0,
        FxHashSet::default(),
        FxHashSet::default(),
        FxHashSet::default(),
    );
    // What no alias has yet: the search stops when it is empty, and the assertion prints it.
    let absent = |most: usize,
                  plain: &FxHashSet<(&str, &str)>,
                  generic: &FxHashSet<String>,
                  used: &FxHashSet<String>|
     -> Vec<String> {
        let mut absent = Vec::new();
        if most != MAX_ALIASES {
            absent.push(format!("{most} aliases, not {MAX_ALIASES}"));
        }
        for layer in ["no layer", "an array", "an optional", "two arrays"] {
            if !plain.iter().any(|&(l, _)| l == layer) {
                absent.push(format!("no alias has {layer}"));
            }
        }
        for kind in ["a value type", "a class or an enum", "a generic type"] {
            if !plain.iter().any(|&(_, k)| k == kind) {
                absent.push(format!("no alias names {kind}"));
            }
        }
        for body in ["[T]", "T?", "[[T]]"] {
            if !generic.contains(body) {
                absent.push(format!("no alias is `{body}`"));
            }
            if !used.contains(body) {
                absent.push(format!("no type is written through `{body}`"));
            }
        }
        absent
    };
    search_seeds(SEEDS, |n| {
        let g = generate(&seed(n));
        let aliases: Vec<_> = (parsed(&g.plain).items.into_iter())
            .filter_map(|item| match item {
                ast::Item::Alias(alias) => Some(alias),
                _ => None,
            })
            .collect();
        most = most.max(aliases.len());
        for alias in aliases {
            let body = alias.ty.to_string();
            if !alias.params.is_empty() {
                // The name is written once in the declaration, and once more for each use.
                if g.plain.matches(&format!("{}<", alias.name.name)).count() > 1 {
                    used.insert(body.clone());
                }
                generic.insert(body);
                continue;
            }
            let (layer, leaf) = if let Some(inner) = body.strip_prefix("[[") {
                ("two arrays", inner.strip_suffix("]]"))
            } else if let Some(inner) = body.strip_prefix('[') {
                ("an array", inner.strip_suffix(']'))
            } else if let Some(inner) = body.strip_suffix('?') {
                ("an optional", Some(inner))
            } else {
                ("no layer", Some(body.as_str()))
            };
            let leaf = leaf.expect("a layer should close where it opens");
            let kind = if Ty::VALUES.iter().any(|ty| ty.to_string() == leaf) {
                "a value type"
            } else if leaf.contains('<') {
                "a generic type"
            } else {
                "a class or an enum"
            };
            plain.insert((layer, kind));
        }
        absent(most, &plain, &generic, &used).is_empty()
    });
    let absent = absent(most, &plain, &generic, &used);
    assert!(absent.is_empty(), "{absent:#?}");
}

#[test]
fn main_should_hold_several_statements() {
    // Each top-level statement of `main` takes a share of its fuel, so the first cannot spend
    // it all, and `main` seldom stops before its first.
    let mut counts: Vec<usize> = seeds()
        .map(|data| {
            // The known sites (decision 3) are statements the generator adds at fixed places.
            let (program, _) = checked(&generate(&data).plain);
            program
                .items
                .into_iter()
                .find_map(|item| match item {
                    ast::Item::Function(f) if f.name.name.as_str() == "main" => {
                        Some(f.body.stmts.len())
                    }
                    ast::Item::Function(_)
                    | ast::Item::Struct(_)
                    | ast::Item::Enum(_)
                    | ast::Item::Const(_)
                    | ast::Item::Alias(_)
                    | ast::Item::Interface(_)
                    | ast::Item::Extend(_) => None,
                })
                .expect("a program should have `main`")
        })
        .collect();
    counts.sort_unstable();
    let empty = counts.iter().filter(|&&n| n == 0).count();
    assert!(empty <= 2, "{empty} empty mains: {counts:?}");
    assert!(counts[counts.len() / 2] >= 4, "{counts:?}");
}

#[test]
fn a_generated_panic_is_rare() {
    // A panic ends the run, so a block ends in one only now and then where another jump can,
    // and seldom where none can; and an `if` expression's branch after the first, seldom. The
    // `return` of each function's depth guard is not a choice, so it is not counted.
    // A known panic site ends the run too, so it is kept in one seed in eight at most.
    let (mut jumps, mut panics, mut ifs, mut panicking, mut sites) = (0, 0, 0, 0, 0);
    for data in seeds() {
        let g = generate(&data);
        sites += g
            .known
            .iter()
            .filter(|known| matches!(known.answer, Answer::Panic(_)))
            .count();
        let mut guard = false;
        for line in g.program.lines().map(str::trim) {
            if line.starts_with("panic(") || line.starts_with("todo") {
                panics += 1;
            } else if line.starts_with("return") && !guard
                || line.starts_with("break")
                || line.starts_with("continue")
            {
                jumps += 1;
            }
            guard = line == "if depth <= 0 {";
        }
        ifs += g.program.matches("(if ").count();
        panicking += g.program.matches("{ panic(").count() + g.program.matches("{ todo").count();
    }
    assert!(
        jumps > 0 && ifs > 0,
        "the seeds should hold jumps and `if`s"
    );
    assert!(
        panics * 16 <= jumps,
        "{panics} panics and {jumps} other jumps end blocks"
    );
    assert!(
        panicking * 32 <= ifs,
        "{panicking} `if` branches panic in {ifs} `if`s"
    );
    assert!(
        sites * 8 <= seeds().count(),
        "{sites} known panic sites in {SEEDS} seeds"
    );
}

#[test]
fn generation_is_deterministic() {
    for data in seeds() {
        let (first, second) = (generate(&data), generate(&data));
        assert_eq!(first.program, second.program);
        assert_eq!(first.rewritten, second.rewritten);
        assert_eq!(first.stdin, second.stdin);
    }
}

/// One walk of the generated programs checks five properties. They are no leak of an inexact value,
/// no class in the heap, no unbounded loop, no out-of-bounds index and the `f64` operand ratio.
#[test]
fn walked_programs_should_hold_every_walk_property() {
    let walk = walk();
    let mut failed: Vec<String> = Vec::new();
    if !walk.leaks.is_empty() {
        failed.push(format!("an inexact value escapes: {:?}", walk.leaks));
    }
    if !walk.heap_classes.is_empty() {
        // Decision 4: an object stored in a field or an element could make a cycle.
        failed.push(format!(
            "a class object goes into the heap: {:?}",
            walk.heap_classes
        ));
    }
    if !walk.unbounded.is_empty() {
        failed.push(format!("loops not bounded: {:?}", walk.unbounded));
    }
    if !walk.out_of_bounds.is_empty() {
        failed.push(format!("indexes out of bounds: {:?}", walk.out_of_bounds));
    }
    // `right_operand` writes its small literal only for an integer type. Float arithmetic, where
    // optimizers miscompile, takes any `f64` expression on its right, a literal about as often as
    // not. Were the small literal taken for an `f64` too, literals would outnumber the rest many
    // times over.
    let [literal, other] = walk.f64_rights;
    if other * 2 <= literal {
        failed.push(format!(
            "{literal} right operands of `f64` arithmetic or `op=` are literals and {other} are not"
        ));
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

#[test]
fn generated_programs_stay_in_budget() {
    for data in seeds() {
        let g = generate(&data);
        assert!(
            g.cost <= BUDGET,
            "cost {} over budget:\n{}",
            g.cost,
            g.program
        );
    }
}

#[test]
fn cost_multiplies_nested_loops() {
    // Loops of 8, 5 and 2 runs around 3 statements: 8 * 5 * 2 * 3.
    let mut cost = Cost::default();
    for bound in [8, 5, 2] {
        cost.enter_loop(bound);
    }
    assert_eq!(cost.depth(), 3);
    for _ in 0..3 {
        cost.statement();
    }
    for _ in 0..3 {
        cost.exit_loop();
    }
    assert_eq!(cost.of_main(&[]), 240);
    // A statement after the loops runs once.
    assert_eq!(cost.depth(), 0);
    cost.statement();
    assert_eq!(cost.of_main(&[]), 241);
}

#[test]
fn cost_counts_call_fanout() {
    // `f` runs one statement and calls itself twice at `depth - 1`; at depth 0 it returns at
    // once, for 1. At depth d it costs its check, its statement and twice f at d - 1.
    let mut body = Cost::default();
    body.statement();
    body.call(0, None);
    body.call(0, None);
    // `f` is function 0, whose cost is not set yet.
    let f = body.of_function(&[[1; DEPTHS]], 0);
    assert_eq!(f, [1, 4, 10, 22, 46]);
    let mut main = Cost::default();
    main.call(0, Some(4));
    assert_eq!(main.of_main(&[f]), 46);
}

#[test]
fn cost_counts_calls_in_loops() {
    // Eight runs of a call costing 17, then one statement: 8 * 17 + 1.
    let mut main = Cost::default();
    main.enter_loop(8);
    main.call(0, Some(1));
    main.exit_loop();
    main.statement();
    assert_eq!(main.of_main(&[[1, 17, 17, 17, 17]]), 137);
}

#[test]
fn a_while_condition_runs_once_more_than_its_body() {
    // A statement in the condition of a `while` of 8 runs 9 times, one in its body 8 times.
    let mut cost = Cost::default();
    cost.enter_condition(8);
    cost.statement();
    cost.exit_loop();
    cost.enter_loop(8);
    cost.statement();
    cost.exit_loop();
    assert_eq!(cost.of_main(&[]), 17);
}

#[test]
fn the_costliest_statement_fits_the_reserve() {
    // A statement in the conditions of three nested `while`s of 8, each in a value block of the
    // condition around it, runs 9 * 9 * 9 times: the most any statement can, which
    // `Cost::statement` asserts the reserve for `main`'s statements covers.
    let mut cost = Cost::default();
    for _ in 0..3 {
        cost.enter_condition(MAX_BOUND);
    }
    cost.statement();
    assert_eq!(cost.of_main(&[]), 729);
}

#[test]
fn main_calls_should_fit_the_budget_left() {
    // `f1` costs 300,000 at depth 2, 354,201 at depth 3 and 100,000 at depth 1. Called twice in
    // a loop of 2, out of the 1,000,000 budget less 400 statements of 729 runs each: 708,400.
    // The first call fits depths 0 to 2 (2 * 354,201 is 708,402) and takes depth 2, leaving
    // 108,400; the second fits only depth 0 (2 * 100,000 is over).
    let data = [2, 1];
    let mut g = Gen::new(&data);
    g.scope.funcs.push(Func {
        name: "f1".to_string(),
        owner: None,
        mut_self: None,
        params: Vec::new(),
        muts: Vec::new(),
        ret: Ty::Unit,
        ret_size: 0,
        cost: [1, 100_000, 300_000, 354_201, 1_000_000],
        inline: false,
        inline_calls: 0,
    });
    g.cost.enter_loop(2);
    g.call(&Ty::Unit, 0);
    g.call(&Ty::Unit, 0);
    assert_eq!(g.w.out.program, "f1(2)f1(0)");
}

/// A `Gen` over `data` in `main`, knowing `f1`, `f2` and `f3`: of an `i64`, of `unit` and of
/// an `[i64]`, each a call of cost 1 at every depth.
fn with_funcs(data: &[u8]) -> Gen<'_> {
    let mut g = Gen::new(data);
    for (name, ret) in [
        ("f1", Ty::Int(IntType::I64)),
        ("f2", Ty::Unit),
        ("f3", Ty::Optional(Box::new(Ty::Int(IntType::I64)))),
    ] {
        g.scope.funcs.push(Func {
            name: name.to_string(),
            owner: None,
            mut_self: None,
            params: Vec::new(),
            muts: Vec::new(),
            ret,
            ret_size: 0,
            cost: [1; DEPTHS],
            inline: false,
            inline_calls: 0,
        });
    }
    g
}

#[test]
fn a_return_gives_a_value_where_its_function_returns_one() {
    // Byte by byte: no statement, then the block's jump, a jump not an `if`, and of the jumps
    // a function's block has, `return`: in `f1`, of an `i64`, with a value; in `f2`, of
    // `unit`, without.
    for (func, text) in [(0, "\nreturn 0"), (1, "\nreturn")] {
        let mut g = with_funcs(&[0, 3, 0, 0]);
        g.scope.func = Some(func);
        g.jumps.ret = true;
        g.stmts(true);
        assert_eq!(g.w.out.program, text);
    }
}

#[test]
fn main_should_print_what_a_call_returns_but_unit() {
    // Byte by byte: one statement in `main`, a call, of the function the third byte names, at
    // depth 0 once the bytes run out. A value is printed, an optional too, and a `unit` call
    // stands alone; the statement gives back the fuel it did not spend.
    for (callee, line) in [(0, "print(f1(0))"), (1, "f2(0)"), (2, "print(f3(0))")] {
        let data = [1, 1, callee];
        let mut g = with_funcs(&data);
        g.main_stmts();
        assert_eq!(g.w.out.program, format!("\n{line}"));
        assert_eq!(g.fuel, FUEL - 1);
    }
}

#[test]
fn a_call_statement_should_name_any_function_the_budget_lets_it() {
    // In `main`, every function, of any type, while the loops around the call run no more
    // times than the budget left, so that a call at depth 0 fits; in a function, itself and
    // the earlier ones, whatever the loops.
    let mut g = with_funcs(&[]);
    g.budget = 8;
    g.cost.enter_loop(8);
    assert_eq!(g.callees_any().len(), 3);
    g.cost.enter_loop(2);
    assert_eq!(g.callees_any().len(), 0);
    g.scope.func = Some(1);
    assert_eq!(g.callees_any().len(), 2);
}

/// What the functions of `program` do to a `mut` parameter, when some `mut` call passes it a
/// place: whether one writes an element of a `mut` array, whether one pushes to a `mut` array,
/// and whether one appends to a `mut` string.
fn mut_writes(program: &str) -> [bool; 3] {
    let mut found = [false; 3];
    let mut rest = program;
    while let Some(at) = rest.find("\nfn ") {
        rest = &rest[at + 1..];
        let function = &rest[..rest.find("\n}\n").unwrap_or(rest.len())];
        let header = function.lines().next().unwrap_or_default();
        let name = header[3..].split('(').next().unwrap_or_default();
        let call = format!("{name}(");
        let called = (program.lines())
            .any(|l| !l.starts_with("fn ") && l.contains(&call) && l.contains("mut "));
        for param in header.split("mut v").skip(1) {
            let (var, ty) = param.split_once(": ").unwrap_or_default();
            let var = format!("v{var}");
            let ty = ty.split([',', ')']).next().unwrap_or_default();
            let array = ty.starts_with('[');
            let element = (0..MAX_MUT_LEN).any(|at| function.contains(&format!("{var}[{at}] = ")));
            found[0] |= called && array && element;
            found[1] |= called && array && function.contains(&format!("{var}.push("));
            found[2] |= called && ty == "string" && function.contains(&format!("{var} += "));
        }
    }
    found
}

/// GIVEN the generated programs
/// WHEN a function takes a `mut` array or a `mut` string, and a `mut` call passes it a place
/// THEN some seed writes an element of the array, some pushes to it, and some appends to the
/// string: the caller's place gets what the function made of it
#[test]
fn some_seed_should_change_and_grow_what_a_mut_call_passes() {
    let mut found = [false; 3];
    search_seeds(SEEDS, |n| {
        let writes = mut_writes(&generate(&seed(n)).program);
        found = [0, 1, 2].map(|i| found[i] || writes[i]);
        found == [true; 3]
    });
    assert_eq!(found, [true; 3], "element write, push, string append");
}

/// GIVEN a function whose `mut` array parameter holds 1 element at least, as its callers give it
/// WHEN it writes the element at 0, and at 1
/// THEN the walk finds the second index out of bounds: it knows the parameter's real length
#[test]
fn the_walk_should_read_the_length_of_a_mut_array_parameter() {
    for (at, in_bounds) in [(0, true), (1, false)] {
        let source = format!(
            "fn f(depth: i64, mut v1: [i64]) {{\n    v1[{at}] = 0\n}}\nfn main() {{\n    let mut xs = [1]\n    f(0, mut xs)\n}}\n"
        );
        let mut walk = Walk::default();
        walk.mut_lens.insert("v1".to_string(), 1);
        walk.program(&source);
        assert_eq!(walk.out_of_bounds.is_empty(), in_bounds, "index {at}");
    }
}

/// GIVEN the bytes of fuzz input crash-e973ec3e, where a block in the first statement of a
/// `mut` function takes the growth that its next statement, a `push`, needs
/// WHEN the generator writes the program
/// THEN it finishes: the `push` checks again that the parameter has the growth
#[test]
fn a_leading_push_should_wait_for_the_growth_that_a_block_left() {
    const INPUT: &[u8] = &[
        10, 39, 215, 215, 215, 215, 215, 215, 215, 215, 215, 215, 215, 215, 215, 215, 215, 215,
        215, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 17, 17, 17, 17, 17, 17, 17, 17, 17,
        17, 17, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255,
        255, 255, 58, 58, 58, 58, 58, 58, 58, 58, 58, 58, 58, 58, 58, 58, 58, 58, 58, 58, 58, 58,
        58, 58, 58, 58, 58, 58, 58, 58, 255, 215, 215, 215, 215, 215, 215, 126, 215, 215, 215, 215,
        215, 215, 215, 215, 215, 17, 215, 26, 17, 215, 215, 215, 215, 215, 215, 215, 215, 215, 215,
        215, 215, 215, 215, 215, 215, 215, 215, 215, 215, 215, 215, 215, 215, 215, 39, 215, 215,
        215, 215, 215, 215, 215, 215, 10, 215, 215, 215, 215, 215, 215, 215, 215, 215, 215, 215,
    ];
    let program = generate(INPUT).program;
    assert!(program.contains("fn main()"), "{program}");
}

/// GIVEN `f1`, `f2` and `f3`, of which `f2` has a `mut` parameter
/// WHEN a call may name a function
/// THEN `f2` is no callee: only a `mut` call names it
#[test]
fn a_function_with_a_mut_parameter_should_be_no_callee_of_an_ordinary_call() {
    let mut g = with_funcs(&[]);
    g.scope.funcs[1].params.push((Ty::Int(IntType::I64), 0));
    g.scope.funcs[1].muts.push(Some(Adds::default()));
    assert_eq!(g.callees_any(), [0, 2]);
    assert_eq!(g.callees(&Ty::Unit, 0), Vec::<usize>::new());
    assert_eq!(g.reachable(), [0, 1, 2]);
}

#[test]
fn fuel_runs_out() {
    let mut g = Gen::new(&[]);
    let spent = (0..=FUEL).filter(|_| g.spend(1)).count();
    assert_eq!(u64::try_from(spent).expect("the count should fit"), FUEL);
}

/// A `Gen` over `data` in `main`, holding `let mut s0: string` with `base` and `room`, inside
/// a loop of `bound` runs if any.
fn with_string(data: &[u8], base: u64, room: u64, bound: Option<u64>) -> Gen<'_> {
    let mut g = Gen::new(data);
    let var = Var::new("s0".to_string(), Ty::String, true, base, room, 0);
    g.scope.vars.push(var);
    if let Some(bound) = bound {
        g.cost.enter_loop(bound);
    }
    g
}

#[test]
fn appending_keeps_a_strings_most_size() {
    // Room for 500 chars: a `+=` of 300 leaves room for 200, and the string can hold 500.
    let mut var = Var::new("s0".to_string(), Ty::String, true, 0, 500, 0);
    var.append(300, 1);
    assert_eq!((var.size, var.room), (500, 200));
    // In a loop of 8, each run may add an eighth of that room; a run of 25 takes it all.
    assert_eq!(var.append_max(8), 25);
    var.append(25, 8);
    assert_eq!((var.size, var.room), (500, 0));
}

#[test]
fn a_string_appends_itself_only_within_its_room() {
    // `s0 += s0` adds all `s0` holds: with room 500 and nothing held yet, once fits ...
    let appended = |bound| {
        (0..=u8::MAX).any(|b| {
            let data = [b; 16];
            let mut g = with_string(&data, 0, 500, bound);
            g.compound();
            g.w.out.program.starts_with("s0 += s0\n") || g.w.out.program == "s0 += s0"
        })
    };
    assert!(appended(None));
    // ... and in a loop of 8 it does not: each run may add only 62.
    assert!(!appended(Some(8)));
}

#[test]
fn a_string_at_half_the_cap_does_not_double() {
    // `let mut s0 = <500 chars>` with room 500 may reach 1,000 chars: `s0 += s0` could reach
    // 2,000 and `s0 + s0` 4,000.
    for b in 0..=u8::MAX {
        let data = [b; 64];
        let mut g = with_string(&data, 500, 500, None);
        g.compound();
        g.w.line();
        g.expr(&Ty::String, MAX_SIZE);
        let text = &g.w.out.program;
        assert!(
            !text.contains("s0 += s0") && !text.contains("(s0 + s0"),
            "{text}"
        );
    }
}

#[test]
fn a_constant_string_stays_within_its_most() {
    // `c0` holds 600 chars, so `(c0 + c0)` would hold 1,200, over the 1,000 of a constant: the
    // right operand, chosen as a name where one fits, is not `c0`.
    let data = [2, 1, 1];
    let mut g = Gen::new(&data);
    g.scope.consts.push(Const {
        name: "c0".to_string(),
        ty: Ty::String,
        value: 0,
        size: 600,
    });
    g.const_expr(&Ty::String, MAX_SIZE);
    assert!(!g.w.out.program.contains("c0 + c0"), "{}", g.w.out.program);
}

#[test]
fn printed_should_be_the_longest_text_of_a_scalar() {
    let chars = |text: &str| u64::try_from(text.chars().count()).expect("the count should fit");
    assert_eq!(
        Ty::Int(IntType::I64).printed(0, None, Nodes::default()),
        chars(&i64::MIN.to_string())
    );
    assert_eq!(
        Ty::Int(IntType::U8).printed(0, None, Nodes::default()),
        chars("255")
    );
    assert_eq!(Ty::Bool.printed(0, None, Nodes::default()), chars("false"));
    assert_eq!(Ty::Char.printed(0, None, Nodes::default()), 1);
    assert_eq!(Ty::String.printed(7, None, Nodes::default()), 7);
    // `print` writes an `f32` or `f64` as Rust's `{:?}`, and with a precision as `{:.p$}`
    // (`crates/runtime/src/float.rs`).
    assert_eq!(
        Ty::Float(FloatType::F32).printed(0, None, Nodes::default()),
        19
    );
    assert_eq!(
        Ty::Float(FloatType::F32).printed(0, Some(0), Nodes::default()),
        chars(&format!("{:.0}", f64::from(-f32::MAX))) + 1
    );
    for p in 1..=6 {
        let longest = format!(
            "{:.p$}",
            f64::from(-f32::MAX),
            p = usize::try_from(p).expect("a precision should fit a `usize`")
        );
        assert_eq!(
            Ty::Float(FloatType::F32).printed(0, Some(p), Nodes::default()),
            chars(&longest)
        );
    }
    assert_eq!(
        Ty::Float(FloatType::F64).printed(0, None, Nodes::default()),
        chars(&format!("{:?}", -2.225_073_858_507_201_4e-308))
    );
    // With no decimals, the point goes too: one char under the bound.
    assert_eq!(
        Ty::Float(FloatType::F64).printed(0, Some(0), Nodes::default()),
        chars(&format!("{:.0}", -f64::MAX)) + 1
    );
    for p in 1..=6 {
        let longest = format!(
            "{:.p$}",
            -f64::MAX,
            p = usize::try_from(p).expect("a precision should fit a `usize`")
        );
        assert_eq!(
            Ty::Float(FloatType::F64).printed(0, Some(p), Nodes::default()),
            chars(&longest)
        );
    }
}

/// One compound type for `printed_should_bound_the_text_of_the_longest_values`: the type, a long
/// value of it that holds `size`, and the `Scope::nodes` of its enums.
struct Longest {
    name: &'static str,
    ty: Ty,
    value: String,
    size: u64,
    nodes: Nodes,
    /// How many percent of the text of the value the bound may be, plain and with `#`. A 0 means
    /// no check: the text fits in 80 columns, so no group breaks, and the bound counts each group
    /// broken.
    loose: [u64; 2],
}

/// Values of every compound type, each as long as its type allows, or as long as the case needs.
/// A bound over the longest text is safe, and the factors in `loose` say where it is far over.
#[expect(clippy::too_many_lines, reason = "one table of cases")]
fn longest_values() -> Vec<Longest> {
    const MIN: &str = "(-9223372036854775808)";
    const F64: &str = "(-2.2250738585072014e-308)";
    // The longest escape of a `string` or a `char`: 8 chars.
    const ESCAPE: &str = "\\u{2028}";
    let many = |text: &str, n: usize| vec![text; n].join(", ");
    let array = |ty: Ty| Ty::Array(Box::new(ty));
    let optional = |ty: Ty| Ty::Optional(Box::new(ty));
    let entry = |name, ty, items: String, size, loose| Longest {
        name,
        ty,
        value: format!("[{items}]"),
        size,
        nodes: Nodes::default(),
        loose,
    };
    let string = |chars: usize| format!("\"{}\"", ESCAPE.repeat(chars));
    let variant = |name: &str, fields: Vec<Ty>, labels: &[&str]| Variant {
        name: name.to_string(),
        recursive: fields.iter().any(|f| matches!(f, Ty::Enum { id: 0, .. })),
        fields,
        labels: labels.iter().map(ToString::to_string).collect(),
        inferable: false,
    };
    let nodes_of = |variants: Vec<Variant>| {
        let mut scope = Scope::default();
        for variant in &variants {
            scope.note(variant);
        }
        scope.nodes
    };
    // `enum E0 { V1  V2(g1: i64, g2: string, g3: E0) }`, and `Result<i64, string>`.
    let chain = Ty::enumeration(0, 1);
    let chain_nodes = nodes_of(vec![
        variant("V1", Vec::new(), &[]),
        variant(
            "V2",
            vec![Ty::Int(IntType::I64), Ty::String, chain.clone()],
            &["g1", "g2", "g3"],
        ),
    ]);
    let result = Ty::Enum {
        id: 0,
        least: 2,
        applied: Some(Rc::new(Applied {
            generic: RESULT,
            args: vec![Ty::Int(IntType::I64), Ty::String],
        })),
    };
    let result_nodes = nodes_of(vec![
        variant("Ok", vec![Ty::Int(IntType::I64)], &[]),
        variant("Err", vec![Ty::String], &[]),
    ]);
    let wide = Ty::enumeration(1, 1);
    let wide_nodes = nodes_of(vec![
        variant("Zero", Vec::new(), &[]),
        variant(
            "Wide",
            vec![Ty::Int(IntType::I64), Ty::String, Ty::Int(IntType::I64)],
            &["first", "second", "third"],
        ),
    ]);
    // A variant of one `string`: its name and parentheses are fewer chars than 8, the chars of
    // each unit of the string.
    let short = Ty::enumeration(2, 1);
    let short_nodes = nodes_of(vec![
        variant("Z", Vec::new(), &[]),
        variant("S", vec![Ty::String], &[]),
    ]);
    // Each node of `E3` writes more than 80 chars, so every group of a chain breaks.
    let links = Ty::enumeration(3, 1);
    let links_nodes = nodes_of(vec![
        variant("Zero", Vec::new(), &[]),
        variant(
            "Link",
            vec![Ty::Int(IntType::I64), Ty::Int(IntType::I64), links.clone()],
            &["first_field", "second_field", "next"],
        ),
    ]);
    let link =
        |inner: &str| format!("E3.Link(first_field: {MIN}, second_field: {MIN}, next: {inner})");
    let long = link(&link(&link(&link(&link("E3.Zero")))));
    // An instance of `G0<T, U>`: a struct counts its fields and its text comes from `nodes`.
    let instance = Ty::Struct {
        id: 1,
        size: 5,
        applied: Some(Rc::new(Applied {
            generic: 0,
            args: vec![array(Ty::String), optional(Ty::Int(IntType::I64))],
        })),
    };
    // Four nodes of `V2`, each with a one-char `string`, on a `V1`: a chain of size 9.
    let node = |inner: &str| format!("E0.V2(g1: {MIN}, g2: {}, g3: {inner})", string(1));
    let deep = node(&node(&node(&node("E0.V1"))));
    vec![
        entry(
            "empty array",
            array(Ty::Int(IntType::I64)),
            String::new(),
            0,
            [100, 100],
        ),
        entry(
            "array of i64",
            array(Ty::Int(IntType::I64)),
            many(MIN, 8),
            8,
            [105, 105],
        ),
        // `None` is 4 chars, which is more than the 3 of a `u8`.
        entry(
            "array of optional u8",
            array(optional(Ty::Int(IntType::U8))),
            many("None", 8),
            8,
            [105, 0],
        ),
        // Under 80 columns when written with `#`: no group breaks, and the bound counts each
        // group broken (the `0` of the cases below that do not break).
        entry(
            "array of u8",
            array(Ty::Int(IntType::U8)),
            many("255", 8),
            8,
            [110, 0],
        ),
        entry(
            "array of f64",
            array(Ty::Float(FloatType::F64)),
            many(F64, 8),
            8,
            [105, 105],
        ),
        entry(
            "array of bool",
            array(Ty::Bool),
            many("false", 8),
            8,
            [110, 0],
        ),
        entry(
            "array of char",
            array(Ty::Char),
            many(&format!("'{ESCAPE}'"), 8),
            8,
            [105, 110],
        ),
        // The element counts 1 unit more than the chars: the bound takes it as a char of 8.
        entry(
            "array of one long string",
            array(Ty::String),
            string(15),
            16,
            [110, 160],
        ),
        // `, ` between the strings is 2 chars, and the bound takes the unit of each as 8.
        entry(
            "array of four strings",
            array(Ty::String),
            many(&string(3), 4),
            16,
            [125, 160],
        ),
        // An empty string is 2 chars, and the bound takes the unit of its slot as 8.
        entry(
            "array of empty strings",
            array(Ty::String),
            many("\"\"", 16),
            16,
            [210, 0],
        ),
        // The two slots of the outer array count 22 chars each, and write 4.
        entry(
            "array of arrays of i64",
            array(array(Ty::Int(IntType::I64))),
            many(&format!("[{}]", many(MIN, 4)), 2),
            10,
            [125, 150],
        ),
        // `None` and `-1` are shorter than the 20 chars that the bound takes for each element.
        entry(
            "array of arrays of optionals",
            array(array(optional(Ty::Int(IntType::I64)))),
            many(&format!("[{MIN}, None, (-1)]"), 2),
            8,
            [270, 0],
        ),
        entry(
            "array of optional strings",
            array(optional(Ty::String)),
            [string(2), "None".to_string(), string(2), "None".to_string()].join(", "),
            8,
            [135, 0],
        ),
        // A variant with no `string` chars: the bound is the text of the value itself.
        Longest {
            name: "variant of an empty string and scalars",
            ty: wide,
            value: format!("E1.Wide(first: {MIN}, second: \"\", third: {MIN})"),
            size: 1,
            nodes: wide_nodes,
            loose: [100, 0],
        },
        // The unit of `E2` is the 8 chars of one char of the `string`, not its own text of 5.
        Longest {
            name: "variant of a string",
            ty: short,
            value: format!("E2.S({})", string(3)),
            size: 4,
            nodes: short_nodes,
            loose: [112, 0],
        },
        // Five nodes and the `Zero`: each group is as deep as its node, and all of them break.
        Longest {
            name: "chain of wide enum values",
            ty: links,
            value: long,
            size: 6,
            nodes: links_nodes,
            loose: [120, 170],
        },
        Longest {
            name: "struct",
            ty: Ty::structure(0, 3),
            value: "S0(a: 1)".to_string(),
            size: 1,
            nodes: nodes_of(vec![variant("S0", vec![Ty::Int(IntType::I64)], &["a"])]),
            loose: [0, 0],
        },
        // Each struct value counts 6 units and uses `nodes` like any other struct. The sample
        // string is 1 char rather than 8-char escapes, so the bound is looser than a flat name.
        Longest {
            name: "array of instances of a generic struct",
            ty: array(instance),
            value: format!("[{}]", many("G0(a: [\"x\"], b: None)", 2)),
            size: 12,
            nodes: nodes_of(vec![variant(
                "G0",
                vec![array(Ty::String), optional(Ty::Int(IntType::I64))],
                &["a", "b"],
            )]),
            loose: [900, 0],
        },
        // Each unit is as many chars as the longest variant, `V2`, and the chain's chars count
        // as units too. The groups nest as deep as the size, which is 9.
        Longest {
            name: "chain of enum values",
            ty: chain,
            value: deep,
            size: 9,
            nodes: chain_nodes,
            loose: [190, 580],
        },
        // The same: an array of 4 results has 8 units, and nests no deeper than 2 groups.
        Longest {
            name: "array of results",
            ty: array(result),
            value: format!(
                "[Err({}), Ok({MIN}), Err({}), Ok({MIN})]",
                string(2),
                string(2)
            ),
            size: 8,
            nodes: result_nodes,
            loose: [195, 620],
        },
    ]
}

#[test]
fn printed_should_bound_the_text_of_the_longest_values() {
    let cases = longest_values();
    let mut source = String::from(
        "struct S0 {\n    a: i64\n}\nstruct G0<T, U> {\n    a: T\n    b: U\n}\nenum E0 {\n    V1\n    V2(g1: i64, g2: string, g3: E0)\n}\nenum E1 {\n    Zero\n    Wide(first: i64, second: string, third: i64)\n}\nenum E2 {\n    Z\n    S(string)\n}\nenum E3 {\n    Zero\n    Link(first_field: i64, second_field: i64, next: E3)\n}\nfn main() {\n",
    );
    for (i, case) in cases.iter().enumerate() {
        let (ty, value) = (&case.ty, &case.value);
        let _ = writeln!(source, "    let v{i}: {ty} = {value}");
        let _ = writeln!(source, "    print(\"=== {i} plain\")\n    print(v{i})");
        let _ = writeln!(
            source,
            "    print(\"=== {i} pretty\")\n    print(\"{{v{i}:#}}\")"
        );
    }
    source.push_str("}\n");
    let out = String::from_utf8(crate::fuzz_program::stdout_of(&source))
        .expect("the output should be UTF-8");
    let chars = |text: &str| u64::try_from(text.chars().count()).expect("the count should fit");
    for (i, case) in cases.iter().enumerate() {
        let (_, from) = out
            .split_once(&format!("=== {i} plain\n"))
            .expect("each case should print its plain marker");
        let (plain, from) = from
            .split_once(&format!("=== {i} pretty\n"))
            .expect("each case should print its pretty marker");
        let pretty = from
            .split("\n=== ")
            .next()
            .expect("a split should have a first part");
        let texts = [plain, pretty].map(|text| text.trim_end_matches('\n'));
        let bounds = [
            case.ty.printed(case.size, None, case.nodes),
            case.ty.printed_pretty(case.size, case.nodes),
        ];
        for (kind, k) in [("plain", 0), ("pretty", 1)] {
            let (printed, bound) = (chars(texts[k]), bounds[k]);
            assert!(
                printed <= bound,
                "{}: the {kind} text has {printed} chars over the bound {bound}:\n{}",
                case.name,
                texts[k]
            );
            assert!(
                case.loose[k] == 0 || 100 * bound <= case.loose[k] * printed,
                "{}: the bound {bound} of the {kind} text of {printed} chars is over {}%",
                case.name,
                case.loose[k]
            );
        }
    }
}

#[test]
fn a_part_whose_spec_does_not_fit_should_be_written_without_it() {
    // An `f32` part, `f32(0.0)`, with 6 decimals: up to 47 chars, over a room of 30. The part is
    // written without its spec and counts the 19 chars of the longest `f32`.
    let data = [0, 0, 2, 0, 0, 0, 1, 6];
    let mut g = Gen::new(&data);
    let info = g.interpolate(30);
    assert_eq!(
        (g.w.out.program.as_str(), info.size),
        ("\"{f32(0.0)}\"", 19)
    );
    // An `f64` part, `0.0`, with 6 decimals: up to 317 chars, over a room of 30. The part is
    // written without its spec and counts the 24 chars of the longest `f64`.
    let mut g = Gen::new(&data);
    g.cu = Unstructured::new(&[0, 1]);
    let info = g.interpolate(30);
    assert_eq!((g.w.out.program.as_str(), info.size), ("\"{0.0}\"", 24));
}

/// What `Gen::interpolate(room)` writes over `data`, after `declare` has put types in the scope,
/// with a `cu` that always picks a compound part: the program text, its size, and the scope's
/// `Nodes`. A byte of `data` is read from the front. The first is the number of parts, the second
/// the length of the text before the part (2, which is `aa` here), then its two chars, the kind
/// of the part (2: a declared type, or an array of a `bare_type` when the scope declares none)
/// and the draws of its value; the last one that the value leaves picks `:#` when it is odd.
fn interpolated(declare: fn(&mut Gen<'_>), data: &[u8], room: u64) -> (String, u64, Nodes) {
    let mut g = Gen::new(data);
    g.cu = Unstructured::new(&[1]);
    declare(&mut g);
    let info = g.interpolate(room);
    (g.w.out.program, info.size, g.scope.nodes)
}

fn declare_nothing(_: &mut Gen<'_>) {}

/// `struct S0 { a: i64 }`.
fn declare_class(g: &mut Gen<'_>) {
    let fields = vec![Field {
        name: "a".to_string(),
        ty: Ty::Int(IntType::I64),
        cap: 0,
    }];
    g.scope.note_struct("S0", &fields);
    g.scope.structs.push(Struct {
        fields,
        size: 1,
        applied: None,
        inferable: false,
        cycle: None,
    });
    g.scope.types.push(Ty::structure(0, 1));
}

/// `enum E0 { V0, V1(bool) }`, with its variants noted as `Gen::enumeration` notes them.
fn declare_enum(g: &mut Gen<'_>) {
    let variant = |name: &str, fields: Vec<Ty>| Variant {
        name: name.to_string(),
        recursive: false,
        fields,
        labels: Vec::new(),
        inferable: false,
    };
    let variants = vec![variant("V0", Vec::new()), variant("V1", vec![Ty::Bool])];
    for variant in &variants {
        g.scope.note(variant);
    }
    g.scope.enums.push(Enum {
        variants,
        least: 1,
        applied: None,
    });
    g.scope.types.push(E0);
}

/// A part of a compound kind that `interpolated` writes.
struct CompoundPart {
    name: &'static str,
    declare: fn(&mut Gen<'_>),
    data: [u8; 14],
    /// The program text that `data` gives.
    text: &'static str,
    /// The part's type; its value is of size 1.
    ty: Ty,
    /// Whether the spec is `:#`.
    pretty: bool,
}

/// A part of each compound kind, with `:#` and with no spec.
fn compound_parts() -> [CompoundPart; 6] {
    let array = Ty::Array(Box::new(Ty::Int(IntType::I64)));
    [
        CompoundPart {
            name: "array, no spec",
            declare: declare_nothing,
            data: [0, 2, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            text: "\"aa{[0]}\"",
            ty: array.clone(),
            pretty: false,
        },
        CompoundPart {
            name: "array, #",
            declare: declare_nothing,
            data: [0, 2, 0, 0, 2, 0, 0, 0, 0, 1, 1, 1, 1, 1],
            text: "\"aa{[257]:#}\"",
            ty: array,
            pretty: true,
        },
        CompoundPart {
            name: "enum, no spec",
            declare: declare_enum,
            data: [0, 2, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            text: "\"aa{E0.V0}\"",
            ty: E0,
            pretty: false,
        },
        CompoundPart {
            name: "enum, #",
            declare: declare_enum,
            data: [0, 2, 0, 0, 2, 0, 0, 1, 1, 1, 1, 1, 1, 1],
            text: "\"aa{E0.V0:#}\"",
            ty: E0,
            pretty: true,
        },
        CompoundPart {
            name: "struct, no spec",
            declare: declare_class,
            data: [0, 2, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            text: "\"aa{S0(a: 0)}\"",
            ty: Ty::structure(0, 1),
            pretty: false,
        },
        CompoundPart {
            name: "struct, #",
            declare: declare_class,
            data: [0, 2, 0, 0, 2, 0, 0, 0, 0, 1, 1, 1, 1, 1],
            text: "\"aa{S0(a: 1):#}\"",
            ty: Ty::structure(0, 1),
            pretty: true,
        },
    ]
}

#[test]
fn interpolate_should_count_a_compound_part_by_the_bound_of_its_text() {
    // Each value is of size 1. For an array, a struct, and an enum, `{x:#}` can write more than
    // `{x}`: the size must be the bound of the text that the spec asks for.
    for CompoundPart {
        name,
        declare,
        data,
        text,
        ty,
        pretty,
    } in compound_parts()
    {
        let (program, size, nodes) = interpolated(declare, &data, 60);
        assert_eq!(program, text, "{name}");
        let (plain, laid_out) = (ty.printed(1, None, nodes), ty.printed_pretty(1, nodes));
        assert!(
            laid_out > plain,
            "{name}: `#` should raise the bound of every compound type"
        );
        // The 2 chars of `aa` and the part.
        assert_eq!(size, 2 + if pretty { laid_out } else { plain }, "{name}");
    }
}

#[test]
fn interpolate_should_write_a_scalar_part_when_no_compound_value_fits() {
    // The room after `aa` is 28: an array of one element has 24 chars with no spec and 32 with
    // `:#`, which is what the part is counted at, so no array fits and the part is an `i64`.
    let (program, size, _) =
        interpolated(declare_nothing, &[0, 2, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0], 30);
    assert_eq!((program.as_str(), size), ("\"aa{0}\"", 2 + 20));
}

#[test]
fn an_int_literal_should_equal_its_written_value() {
    // The folder reads the value, the compiler the text: if they differ, a const the folder
    // takes for safe can overflow (E0088). Every first byte picks a form; the rest, its value.
    assert_eq!(
        Gen::new(&[]).int_literal(),
        ("0".to_string(), 0),
        "the smallest choice"
    );
    let parse_literal = |text: &str| -> i128 {
        let digits = text.trim_matches(['(', ')']).replace('_', "");
        let (negative, digits) = match digits.strip_prefix('-') {
            Some(digits) => (true, digits),
            None => (false, digits.as_str()),
        };
        let (radix, digits) = match digits.get(..2) {
            Some("0x") => (16, &digits[2..]),
            Some("0b") => (2, &digits[2..]),
            Some("0o") => (8, &digits[2..]),
            _ => (10, digits),
        };
        let magnitude = i128::from_str_radix(digits, radix).expect("a literal should parse");
        if negative { -magnitude } else { magnitude }
    };
    for form in 0..=u8::MAX {
        for rest in [&[][..], &[1], &[7, 200, 3, 99, 250, 18, 77, 5]] {
            let data = [&[form][..], rest].concat();
            let (text, value) = Gen::new(&data).int_literal();
            assert_eq!(parse_literal(&text), value, "{text} on {data:?}");
        }
    }
    for num in NumberType::ACTIVE {
        let NumberType::Int(int) = num else {
            continue;
        };
        let mut seen = FxHashSet::default();
        for form in [0_u8, 1, 2, 3, 4, 5, 6, 7, 60, 61, 62, 63] {
            for rest in [
                &[][..],
                &[1, 17, 23, 31],
                &[7, 200, 3, 99, 250, 18, 77, 5],
                &[42, 13, 199, 88, 201, 55, 144, 233],
                &[255, 128, 64, 32, 16, 8, 4, 2],
            ] {
                let data = [&[form][..], rest].concat();
                let mut g = Gen::new(&data);
                g.ru = Unstructured::new(&[]);
                let (text, value) = g.int_literal_for(*int, false);
                assert!(
                    int.contains(value),
                    "{} value {value} out of range for `{text}` on {data:?}",
                    int.name()
                );
                assert_eq!(
                    parse_literal(&text),
                    value,
                    "{} `{text}` on {data:?}",
                    int.name()
                );
                seen.insert(value);
            }
        }
        assert!(
            seen.len() > 3,
            "{} produced too few distinct values across inputs: {seen:?}",
            int.name()
        );
    }
}

#[test]
fn rare_constant_forms_check_clean() {
    // Each input chooses, byte by byte, no class or enum, no generic type, one instance of
    // `Result` over two `i64`s, no generic function, an item, a constant, its type, no
    // annotation, and then its form, ending once the bytes run out, where every choice is the
    // first.
    for (data, form) in [
        // `-(e)` of the smallest `i64`, which has no negation: `e` alone.
        (
            &[0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 1, 0, 63][..],
            "const c1 = (-9223372036854775808)\n",
        ),
        // `a - b` of the smallest `i64` and a negative literal, which fits where `a + b` would
        // overflow: the fold must know the literal's sign.
        (
            &[0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 3, 0, 63, 0, 6, 0, 0, 0][..],
            "const c1 = ((-9223372036854775808) - (-1))\n",
        ),
        // `(a && b)` and `(a || b)` of `bool`s.
        (
            &[0, 0, 0, 0, 0, 0, 1, 0, 3, 0, 3, 1][..],
            "const c1 = (false && false)\n",
        ),
        (
            &[0, 0, 0, 0, 0, 0, 1, 0, 3, 0, 3, 1, 0, 0, 1][..],
            "const c1 = (false || false)\n",
        ),
    ] {
        let g = generate(data);
        assert!(g.program.starts_with(form), "{}", g.program);
        checked(&g.program);
    }
}

/// GIVEN `a` as the remainder of a literal by the length of `xs` and one
/// WHEN the walker reads a range index of `xs`
/// THEN it accepts a range that stays in `0..=len` for any length, and flags any other
#[test]
fn the_walker_should_flag_a_range_that_can_leave_its_array() {
    let rows = [
        ("a..", true),
        ("a..xs.len()", true),
        ("..xs.len()", true),
        ("a..=a - 1", true),
        ("..=xs.len() - 1", true),
        ("a..a + 9", false),
        ("..=xs.len()", false),
        ("a - 1..", false),
        ("1..0", false),
        ("xs.len() + 1..", false),
    ];
    for (range, in_bounds) in rows {
        let program = format!(
            "fn main() {{\n    let xs = [1, 2, 3]\n    let a = 5 % (xs.len() + 1)\n    print(xs[{range}])\n}}\n"
        );
        let mut walk = Walk::default();
        walk.program(&program);
        assert_eq!(walk.out_of_bounds.is_empty(), in_bounds, "range `{range}`");
    }
}

/// What the walker marks for `source`, which must check.
fn marked(source: &str) -> FxHashSet<String> {
    let mut walk = Walk::default();
    walk.program(source);
    walk.seen
}

#[test]
fn the_walker_should_mark_a_generic_call_by_how_it_names_its_type_arguments() {
    let program = |body: &str| {
        format!(
            "fn id<T>(x: T) -> T {{
    x
}}
fn again<T>(x: T) -> T {{
    {body}
}}
fn main() {{
    print(id(1))
}}
"
        )
    };
    let key =
        |kind: &str| format!("reach: a generic function is called with {kind} type arguments");
    // `main` infers, and a generic function that calls `id` is one that calls a generic one.
    let seen = marked(&program("id(x)"));
    assert!(seen.contains(&key("inferred")));
    assert!(!seen.contains(&key("written")));
    assert!(seen.contains("reach: a generic function calls a generic function"));
    let seen = marked(&program("id<T>(x)"));
    assert!(seen.contains(&key("written")));
    // A call from `main` is no call from a generic function.
    let seen = marked(&program("x"));
    assert!(!seen.contains("reach: a generic function calls a generic function"));
}

#[test]
fn the_walker_should_mark_an_inferred_class_and_variant_apart_from_a_written_one() {
    let program = |class: &str, variant: &str| {
        format!(
            "struct B<T> {{
    _v: T
}}
enum E<T> {{
    Z
    C(T)
}}
fn main() {{
    let _ = {class}
    let _ = {variant}
}}
"
        )
    };
    let keys = [
        "reach: a generic class is built with written type arguments",
        "reach: a generic class is built with inferred type arguments",
        "reach: a generic variant is built with inferred type arguments",
    ];
    let marks =
        |class: &str, variant: &str| keys.map(|k| marked(&program(class, variant)).contains(k));
    assert_eq!(marks("B(_v: 1)", "E.C(1)"), [false, true, true]);
    assert_eq!(marks("B<i64>(_v: 1)", "E<i64>.C(1)"), [true, false, false]);
}

#[test]
fn the_walker_should_mark_a_result_built_by_bare_names_and_matched() {
    let program = |build: &str| {
        format!(
            "fn main() {{
    let r: Result<i64, string> = {build}
    match r {{
        Ok(n) => print(n)
        Err(e) => print(e)
    }}
}}
"
        )
    };
    let keys = [
        "reach: `Ok` builds a `Result`",
        "reach: `Err` builds a `Result`",
        "reach: a `match` on a `Result`",
    ];
    let marks = |build: &str| keys.map(|k| marked(&program(build)).contains(k));
    assert_eq!(marks("Ok(1)"), [true, false, true]);
    assert_eq!(marks("Err(\"x\")"), [false, true, true]);
    // The qualified spelling is no bare name.
    assert_eq!(marks("Result.Ok(1)"), [false, false, true]);
}

#[test]
fn the_walker_should_mark_a_match_in_a_generic_function_only() {
    let key = "reach: a generic function matches a generic enum";
    let program = |generic: &str| {
        format!(
            "enum E<T> {{
    Z
    C(T)
}}
fn unwrap{generic}(e: E<i64>, d: i64) -> i64 {{
    match e {{
        E.C(p) => p
        _ => d
    }}
}}
fn main() {{}}
"
        )
    };
    assert!(!marked(&program("")).contains(key));
    // `unwrap<T>` has a type parameter, though `E<i64>` does not name it.
    assert!(marked(&program("<T>")).contains(key));
}

#[test]
fn the_walker_should_mark_a_type_argument_that_is_itself_applied() {
    let key = "reach: a generic type is a type argument";
    let program = |ty: &str| {
        format!(
            "struct B<T> {{
    _v: T
}}
fn take(b: {ty}) {{}}
fn main() {{}}
"
        )
    };
    assert!(marked(&program("B<B<i64>>")).contains(key));
    assert!(!marked(&program("B<i64>")).contains(key));
}

#[test]
fn the_walker_should_mark_the_rank_of_each_payload_field() {
    let seen = marked(
        "enum Two<T> {
    Both(T, T)
}
enum Expr {
    Lit(i64)
    Pair(Two<Expr>)
}
enum Tree<T> {
    Leaf
    Node(Tree<T>, T, Tree<T>)
}
interface I {
    type Item
}
struct W: I {
    type Item = i64
}
enum Holder<T: I> {
    Item(T.Item)
}
fn main() {}
",
    );
    for rank in ["Plain", "Own", "Never", "Assoc"] {
        assert!(seen.contains(&format!("tir::Rank::{rank}")), "{rank}");
    }
    for rank in ["Open", "Late"] {
        assert!(!seen.contains(&format!("tir::Rank::{rank}")), "{rank}");
    }
}

/// An enum is `Option`-shaped in either order of its variants. It is `Option`-shaped only when
/// its field's storage has a spare value: a `Link?` box and an `i64` have none.
#[test]
fn the_walker_should_mark_an_option_shaped_enum_by_its_niche() {
    let shaped = "enum Rev {\n    Just(char)\n    Nothing\n}\nenum Chain {\n    End\n    Next(Chain)\n}\nfn main() {}\n";
    let tagged = "enum Link {\n    End\n    Next(Link?)\n}\nenum Wide {\n    A\n    B(i64)\n}\nenum Two {\n    A(char)\n    B(char)\n}\nfn main() {}\n";
    let keys = [
        "reach: an `Option`-shaped enum has a niche",
        "reach: an `Option`-shaped enum holds itself",
    ];
    let (seen, not_seen) = (marked(shaped), marked(tagged));
    for key in keys {
        assert!(seen.contains(key), "{key}");
        assert!(!not_seen.contains(key), "{key}");
    }
}

#[test]
fn the_walker_should_see_a_type_parameter_before_mono_makes_copies() {
    let seen = marked("fn id<T>(x: T) -> T {\n    x\n}\nfn main() {}\n");
    assert!(seen.contains("types::TypeKind::Param"));
    assert!(!marked("fn main() {}\n").contains("types::TypeKind::Param"));
}

#[test]
fn the_walker_marks_both_readings_of_break_x_minus_1_by_spelling() {
    // `break l -1` and `break v -1` are the two readings; with parentheses, neither is.
    let marks = |breaks: [&str; 2]| {
        let mut walk = Walk::default();
        walk.program(&format!(
            "fn main() {{
    let v = 2
    let mut c = 1
    let _ = l: loop {{
        if c == 0 {{ {} }}
        c -= 1
    }}
    let mut d = 1
    let _ = loop {{
        if d == 0 {{ {} }}
        d -= 1
    }}
}}
",
            breaks[0], breaks[1]
        ));
        [
            "reach: `break l -1` is a label and `-1`",
            "reach: `break x -1` is `x - 1`",
        ]
        .map(|key| walk.seen.contains(key))
    };
    assert_eq!(marks(["break l -1", "break v -1"]), [true, true]);
    assert_eq!(marks(["break l (-1)", "break (v - 1)"]), [false, false]);
    assert_eq!(marks(["break l -2", "break v -2"]), [false, false]);
}

#[test]
fn the_walker_reports_unbounded_loops_and_stray_indexes() {
    // Indexes past the end, `[e][1]` among them where it is not a later branch of an `if`, and
    // a `while`, a `while let`, a `for` and a `loop` of 9 runs or no bound at all, and `loop`s
    // with no counter or a guard on no counter: the walker lists each.
    // `b[1]` is in bounds through the block, and `[1][1]` in a later branch is meant to panic.
    let program = "fn main() {
    let a = [1, 2]
    let _ = a[2]
    let _ = [1, 2][2]
    let _ = [1][1]
    let b: [i64] = ({
        [1, 2]
    })
    let _ = b[1]
    let _ = (if true { [1][1] } else { [1][1] })
    let _ = (if true { 0 } else if false { [1][1] } else { [1][1] })
    let mut c = 9
    while c > 0 {
        c -= 1
    }
    while let v = read_line() {
        print(v)
    }
    for v in [1, 2, 3, 4, 5, 6, 7, 8, 9] {
        print(v)
    }
    let mut d = 9
    loop {
        if d == 0 { break }
        d -= 1
    }
    loop {
        break
    }
    let mut e = 1
    loop {
        if e + 1 == 0 { break }
        e -= 1
    }
}
";
    let mut walk = Walk::default();
    walk.program(program);
    let listed: Vec<&str> = walk
        .out_of_bounds
        .iter()
        .filter_map(|index| {
            let at: usize = index.rsplit_once(' ')?.1.parse().ok()?;
            Some(program[at..].split_once('\n')?.0)
        })
        .collect();
    assert_eq!(
        listed,
        ["a[2]", "[1, 2][2]", "[1][1]", "[1][1] } else { [1][1] })"],
        "{:?}",
        walk.out_of_bounds
    );
    assert!(walk.seen.contains("reach: an index is meant to panic"));
    assert!(walk.seen.contains("reach: an index reads a local"));
    let unbounded: Vec<&str> = walk
        .unbounded
        .iter()
        .filter_map(|loop_| Some(loop_.split_once(" at byte")?.0))
        .collect();
    assert_eq!(
        unbounded,
        [
            "a `while`",
            "a `while let`",
            "a `for`",
            "a `loop`",
            "a `loop`",
            "a `loop`"
        ]
    );
}

#[test]
fn the_walker_should_list_a_loop_whose_panic_can_jump() {
    // Only `loop { panic("x") }` ends at its first step, because its message is a literal. A
    // call of another function, or a message that jumps, is listed. This holds for a message
    // with an interpolation too: `panic("a{o ?? continue}")` compiles and does not stop.
    let program = "fn main() {
    let c = true
    let o: string? = None
    loop {
        panic(\"x\")
    }
    loop {
        print(\"x\")
    }
    loop {
        panic(if c { continue } else { \"x\" })
    }
    loop {
        panic(o ?? continue)
    }
    loop {
        panic(\"a{o ?? continue}\")
    }
}
";
    let mut walk = Walk::default();
    walk.program(program);
    let listed: Vec<&str> = walk
        .unbounded
        .iter()
        .filter_map(|loop_| {
            let at: usize = loop_.rsplit_once(' ')?.1.parse().ok()?;
            Some(program[at..].lines().nth(1)?.trim())
        })
        .collect();
    assert_eq!(
        listed,
        [
            "print(\"x\")",
            "panic(if c { continue } else { \"x\" })",
            "panic(o ?? continue)",
            "panic(\"a{o ?? continue}\")"
        ],
        "{:?}",
        walk.unbounded
    );
}

/// What `expr` writes for `ty` within `max`, nested `nesting` deep, the size it counts and the
/// elements it knows of, over 4,096 short inputs.
fn written(ty: &Ty, max: u64, nesting: u32) -> impl Iterator<Item = (String, u64, u64)> {
    (0..4_096).map(move |mut state| {
        let data: Vec<u8> = (0..4)
            .flat_map(|_| splitmix64(&mut state).to_le_bytes())
            .collect();
        let mut g = Gen::new(&data);
        g.nesting = nesting;
        let info = g.expr(ty, max);
        (g.w.out.program, info.size, info.len)
    })
}

/// The chars of a string literal at the start of `text` with no escape or interpolation, and
/// the text after it.
fn plain(text: &str) -> Option<(u64, &str)> {
    let (literal, rest) = text.strip_prefix('"')?.split_once('"')?;
    let chars = u64::try_from(literal.chars().count()).expect("the count should fit");
    (!literal.contains(['\\', '{'])).then_some((chars, rest))
}

/// The chars of each element of `text`, an array literal of string literals with no escape or
/// interpolation.
fn plain_list(text: &str) -> Option<Vec<u64>> {
    let mut rest = text.strip_prefix('[')?;
    let mut parts = Vec::new();
    while let Some((chars, after)) = plain(rest) {
        parts.push(chars);
        rest = after.strip_prefix(", ").unwrap_or(after);
    }
    (rest == "]").then_some(parts)
}

#[test]
fn an_array_literal_counts_its_slots_and_elements() {
    // `["ab", "c"]` is 2 slots and 3 chars: 5. Nested as deep as can be, the elements are
    // literals.
    let mut seen = 0;
    for (text, size, known) in written(&Ty::Array(Box::new(Ty::String)), 40, MAX_NESTING) {
        let parts = plain_list(&text).unwrap_or_default();
        if parts.len() >= 2 && parts.iter().sum::<u64>() > 0 {
            let len = u64::try_from(parts.len()).expect("the count should fit");
            assert_eq!(size, len + parts.iter().sum::<u64>(), "{text}");
            assert_eq!(known, len, "{text}");
            seen += 1;
        }
    }
    assert!(
        seen > 0,
        "no input should fail to write a literal of plain strings"
    );
}

#[test]
fn a_fill_counts_each_copy() {
    // `["ab"; 3]` is 3 slots of 2 chars each: 9.
    let mut seen = 0;
    for (text, size, known) in written(&Ty::Array(Box::new(Ty::String)), 100, 0) {
        let fill = text
            .strip_prefix('[')
            .and_then(plain)
            .and_then(|(chars, rest)| {
                let len = rest
                    .strip_prefix("; ")?
                    .strip_suffix(']')?
                    .parse::<u64>()
                    .ok()?;
                Some((chars, len))
            });
        if let Some((chars, len)) = fill.filter(|&(chars, len)| chars > 0 && len >= 2) {
            assert_eq!(size, len + len * chars, "{text}");
            assert_eq!(known, len, "{text}");
            seen += 1;
        }
    }
    assert!(
        seen > 0,
        "no input should fail to write a fill of a plain string"
    );
}

#[test]
fn a_split_should_count_what_its_parts_can_take() {
    // Of `n` chars, `chars` gives `n` and `bytes` up to `4 * n`. `words` gives up to `n + 1`
    // words, and `lines` up to `n` lines.
    type Size = fn(u64) -> u64;
    let splits: [(Ty, &str, Size); 4] = [
        (Ty::Char, "chars", |n| n),
        (Ty::Int(IntType::U8), "bytes", |n| 4 * n),
        (Ty::String, "words", |n| n + 1),
        (Ty::String, "lines", |n| n),
    ];
    for (element, method, size_of) in splits {
        let mut seen = 0;
        for (text, size, _) in written(&Ty::Array(Box::new(element)), 100, 0) {
            let suffix = format!(").{method}())");
            let split = text.strip_prefix("((").and_then(plain);
            if let Some((chars, rest)) = split.filter(|(chars, rest)| *chars > 0 && *rest == suffix)
            {
                assert_eq!(size, size_of(chars), "{text} {rest}");
                seen += 1;
            }
        }
        assert!(
            seen > 0,
            "no input should fail to write `{method}` of a plain string"
        );
    }
}

/// A `Gen` over `data` in `main`, holding `let mut s0: [string]` of `len` elements with `base`
/// and `room`, inside a loop of `bound` runs if any.
fn with_strings(data: &[u8], len: u64, base: u64, room: u64, bound: Option<u64>) -> Gen<'_> {
    let mut g = with_string(data, base, room, bound);
    let var = &mut g.scope.vars[0];
    var.ty = Ty::Array(Box::new(Ty::String));
    var.len = len;
    var.size = super::expr::array_size(len, base) + room;
    g
}

/// The checker reads the element of `s0[i] op= e` before `e`. That read may panic. So a later
/// operand runs after an effect, even when `e` is a literal. A rewrite that moves a `let` into
/// `e` then breaks the condition of the Let rewrite.
#[test]
fn an_element_compound_should_count_as_an_effect_before_its_value() {
    let mut seen = 0;
    for mut state in 0..256 {
        let data: Vec<u8> = (0..32)
            .flat_map(|_| splitmix64(&mut state).to_le_bytes())
            .collect();
        let mut g = with_strings(&data, 3, 2, 100, None);
        g.compound();
        if g.w.out.program.starts_with("s0[") {
            seen += 1;
            assert!(g.ctx.effect, "{}", g.w.out.program);
        }
    }
    assert!(seen > 0, "no input should fail to compound an element");
}

#[test]
fn an_element_takes_at_most_its_base() {
    // `s0` holds 3 strings of 2 chars at most: 9 in all, but `s0[i] = e` may write 2 chars only.
    let mut seen = 0;
    for mut state in 0..1_024 {
        let data: Vec<u8> = (0..32)
            .flat_map(|_| splitmix64(&mut state).to_le_bytes())
            .collect();
        let mut g = with_strings(&data, 3, 2, 0, None);
        g.stmts(false);
        for line in g.w.out.program.lines() {
            let assigned = ["s0[0] = ", "s0[1] = ", "s0[2] = "]
                .into_iter()
                .find_map(|prefix| line.trim_start().strip_prefix(prefix))
                .and_then(plain);
            if let Some((chars, _)) = assigned {
                assert!(chars <= 2, "{line}");
                seen += 1;
            }
        }
    }
    assert!(
        seen > 0,
        "no input should fail to assign a plain string to an element"
    );
}

#[test]
fn an_element_appends_another_only_within_the_room() {
    // `s0[i] += (s0[j])` adds all an element can hold, its base and the room: with room 500 and
    // no base, once fits ...
    let appended = |bound| {
        (0..=u8::MAX).any(|b| {
            let data = [b; 16];
            let mut g = with_strings(&data, 2, 0, 500, bound);
            g.compound();
            let text = &g.w.out.program;
            text.starts_with("s0[") && text.contains("] += (s0[")
        })
    };
    assert!(appended(None));
    // ... and in a loop of 8 it does not: each run may add only 62.
    assert!(!appended(Some(8)));
}

#[test]
fn expression_should_stay_within_its_most() {
    // Every type is checked with and without an expected type. Each bound ranges from the least
    // value up to a few elements. An `S0` optional below the 9 of an `S0` is included.
    let string = || Box::new(Ty::String);
    let structure = || Ty::structure(0, 9);
    let types = [
        Ty::Int(IntType::I64),
        Ty::Char,
        Ty::String,
        Ty::Array(string()),
        Ty::Array(Box::new(Ty::Array(string()))),
        Ty::Array(Box::new(Ty::Char)),
        Ty::Array(Box::new(Ty::Int(IntType::U8))),
        Ty::Optional(string()),
        Ty::Optional(Box::new(Ty::Array(string()))),
        structure(),
        E0,
        Ty::Optional(Box::new(structure())),
        Ty::Optional(Box::new(E0)),
        Ty::Array(Box::new(E0)),
    ];
    for ty in &types {
        for max in [0, 1, 2, 3, 7, 9, 40]
            .into_iter()
            .filter(|max| ty.floor() <= *max)
        {
            for synth in [false, true]
                .into_iter()
                .filter(|&synth| !synth || ty.least() <= max)
            {
                for mut state in 0..64 {
                    let data: Vec<u8> = (0..8)
                        .flat_map(|_| splitmix64(&mut state).to_le_bytes())
                        .collect();
                    let mut g = Gen::new(&data);
                    declare(&mut g);
                    g.ctx.synth = synth;
                    let size = g.expr(ty, max).size;
                    let text = &g.w.out.program;
                    assert!(size <= max, "{ty} within {max}: {size} for {text}");
                }
            }
        }
    }
}

#[test]
fn a_program_should_spend_no_more_than_its_fuel() {
    // Holding fuel back for `main` keeps the total `FUEL`: the cost reserve for `main`'s
    // statements assumes no more.
    for data in seeds() {
        let mut g = Gen::new(&data);
        g.program(false);
        assert!(g.fuel <= FUEL, "{} left of {FUEL}", g.fuel);
    }
}

#[test]
fn mutable_array_should_count_its_slots_bases_and_room() {
    // Each `let mut` array's most size covers a slot and a base per element and the room left
    // for `+=` on them, within `MAX_SIZE`: 8 strings of 64 chars, 520 in all, leave room for at
    // most 480 more, so 16 or 64 but not the 500 a `string` local may have. Only `string`
    // elements grow, so only their arrays get room.
    let mut widest = 0;
    for element in [
        Ty::String,
        Ty::Int(IntType::I64),
        Ty::Array(Box::new(Ty::String)),
    ] {
        for mut state in 0..1_024 {
            let data: Vec<u8> = (0..8)
                .flat_map(|_| splitmix64(&mut state).to_le_bytes())
                .collect();
            let mut g = Gen::new(&data);
            let ty = Ty::Array(Box::new(element.clone()));
            g.array_let("v0".to_string(), ty, &element);
            let var = &g.scope.vars[0];
            let least = var.len + var.len * var.base + var.room;
            assert!(
                least <= var.size && var.size <= MAX_SIZE,
                "{}",
                g.w.out.program
            );
            assert!(
                element == Ty::String || var.room == 0,
                "{}",
                g.w.out.program
            );
            if element == Ty::String && var.len == MAX_BOUND && var.base == 64 && var.room > 0 {
                widest += 1;
            }
        }
    }
    assert!(
        widest > 0,
        "no input should fail to write 8 strings of 64 chars with room"
    );
}

/// A `Gen` over `data` in `main`, holding `let mut v0: [i64]` of 2 elements with `grow` for
/// pushes, inside a loop of `bound` runs if any.
fn with_growth(data: &[u8], grow: u64, bound: Option<u64>) -> Gen<'_> {
    let mut g = Gen::new(data);
    let mut var = Var::new(
        "v0".to_string(),
        Ty::Array(Box::new(Ty::Int(IntType::I64))),
        true,
        0,
        0,
        0,
    );
    (var.len, var.grow, var.size) = (2, grow, 2 + grow);
    g.scope.vars.push(var);
    if let Some(bound) = bound {
        g.cost.enter_loop(bound);
    }
    g
}

/// Each `push` onto an array of numbers adds one slot at each run of every loop around it. It
/// takes that much of the growth. The growth is 3 in all, so 3 pushes fit outside a loop. Only 1
/// fits in a loop of 2 runs.
#[test]
fn a_push_should_take_the_growth_of_its_array_at_each_run() {
    for (bound, pushes) in [(None, 3), (Some(2), 1)] {
        for mut state in 0..64 {
            let data: Vec<u8> = (0..32)
                .flat_map(|_| splitmix64(&mut state).to_le_bytes())
                .collect();
            let mut g = with_growth(&data, 3, bound);
            // One more than the growth allows, so that a push that takes nothing fails here.
            for _ in 0..4 {
                if g.push_targets().is_empty() {
                    break;
                }
                g.push_stmt();
                g.w.line();
            }
            let program = &g.w.out.program;
            assert_eq!(program.matches("v0.push(").count(), pushes, "{program}");
            assert!(g.push_targets().is_empty(), "{program}");
        }
    }
}

/// A mutable array of a type with no class object gets growth for pushes. Its most size, growth
/// included, stays within `MAX_SIZE`. Some arrays get growth, and the full ones get none.
#[test]
fn a_mutable_array_should_get_growth_within_the_most_size() {
    let (mut with, mut without) = (0, 0);
    for element in [
        Ty::String,
        Ty::Int(IntType::I64),
        Ty::Array(Box::new(Ty::String)),
    ] {
        for mut state in 0..1_024 {
            let data: Vec<u8> = (0..8)
                .flat_map(|_| splitmix64(&mut state).to_le_bytes())
                .collect();
            let mut g = Gen::new(&data);
            let ty = Ty::Array(Box::new(element.clone()));
            g.array_let("v0".to_string(), ty, &element);
            let var = &g.scope.vars[0];
            assert!(var.size <= MAX_SIZE, "{}", g.w.out.program);
            assert!(
                [0, super::stmt::GROW].contains(&var.grow),
                "{}",
                g.w.out.program
            );
            // The size covers the growth beside the elements the array holds now.
            let held = var.len + var.len * var.base + var.room;
            assert!(held + var.grow <= var.size, "{}", g.w.out.program);
            // An array that leaves twice the growth free always gets it.
            if held + 2 * super::stmt::GROW <= MAX_SIZE {
                assert_eq!(var.grow, super::stmt::GROW, "{}", g.w.out.program);
            }
            if var.grow > 0 {
                with += 1;
            } else {
                without += 1;
            }
        }
    }
    assert!(with > 0 && without > 0, "{with} {without}");
}

/// A push onto an element of an array of arrays stays below the length the array holds at least.
#[test]
fn a_push_onto_an_element_should_stay_below_the_length() {
    let mut seen = [false; 3];
    for mut state in 0..1_024 {
        let data: Vec<u8> = (0..32)
            .flat_map(|_| splitmix64(&mut state).to_le_bytes())
            .collect();
        let mut g = with_growth(&data, 64, None);
        let var = &mut g.scope.vars[0];
        var.ty = Ty::Array(Box::new(Ty::Array(Box::new(Ty::Int(IntType::I64)))));
        var.len = 3;
        g.push_stmt();
        for (at, seen) in seen.iter_mut().enumerate() {
            *seen |= g.w.out.program.contains(&format!("v0[{at}].push("));
        }
        assert!(
            !g.w.out.program.contains("v0[3].push("),
            "{}",
            g.w.out.program
        );
    }
    assert_eq!(seen, [true; 3]);
}

/// A `push` is planned only where the growth covers the smallest value of the element. Seeds 1818
/// and 4814 once asked for a `Result<bool, string>` in no room.
#[test]
fn a_push_should_get_room_for_the_smallest_value_of_its_element() {
    for n in [1818, 4814] {
        checked(&generate(&seed(n)).program);
    }
}

/// An array with no growth takes no `push`, while one that a statement declares may.
#[test]
fn an_array_without_growth_should_take_no_push() {
    for mut state in 0..1_024 {
        let data: Vec<u8> = (0..32)
            .flat_map(|_| splitmix64(&mut state).to_le_bytes())
            .collect();
        let mut g = with_growth(&data, 0, None);
        g.stmts(false);
        assert!(!g.w.out.program.contains("v0.push("), "{}", g.w.out.program);
    }
}

/// The programs of the seeds push onto a local, onto an element of an array and onto a `mut`
/// field, and now and then through `?.`. A guard keeps the field within its cap.
#[test]
fn a_push_should_reach_a_local_an_element_and_a_guarded_field() {
    let (mut local, mut element, mut field) = (false, false, false);
    search_seeds(SEEDS, |n| {
        let program = generate(&seed(n)).plain;
        let lines: Vec<&str> = program.lines().map(str::trim_start).collect();
        for (at, line) in lines.iter().enumerate() {
            let Some((place, _)) = line.split_once(".push(") else {
                continue;
            };
            let (place, through) = place
                .strip_suffix('?')
                .map_or((place, false), |place| (place, true));
            if place.ends_with(']') {
                element = true;
            } else if place.contains('.') {
                field = true;
                let guard = lines[at - 1];
                // Through `?.`, the guard reads an absent object as holding no element.
                let length = format!("{place}{}.len()", "?".repeat(usize::from(through)));
                assert!(
                    guard.starts_with("if ") && guard.contains(&length) && guard.contains(" < "),
                    "{place} is pushed to outside its guard: {guard}"
                );
            } else {
                local = true;
            }
        }
        local && element && field
    });
    assert!(
        local && element && field,
        "{local} {element} {field}: a local, an element and a field"
    );
}

/// GIVEN a program with a `loop` in the value of a `let` and breaks of the kinds in the table
/// WHEN the walk reads it
/// THEN the key of a conversion and of a crossing are marked as the table says, each one when the
/// checker did that work
/// AND the loop's join converts each value that it lifts, in any order
/// AND a written `Some(..)` gives the typed tree of a wrap that the join did not make
#[test]
#[expect(clippy::too_many_lines, reason = "one table of whole programs")]
fn a_loop_key_should_mark_what_the_checker_did() {
    /// The loop with two `break`s, and with three. The loops count down from one.
    fn flat(breaks: &[&str]) -> String {
        let (first, rest) = breaks.split_first().expect("a loop should have a break");
        let (last, middle) = rest.split_last().expect("a loop should have two breaks");
        let middle: String = (middle.iter())
            .flat_map(|value| [" if c == 0 { break ", value, " }\n"])
            .collect();
        format!("loop {{\n if c == 0 {{ break {first} }}\n c -= 1\n{middle} break {last}\n}}")
    }
    /// A `main` with the `lets`, and `loop_text` as the value of a `let` with the written type
    /// `ty`, or with none.
    fn program(lets: &str, ty: Option<&str>, loop_text: &str) -> String {
        let ty = ty.map_or(String::new(), |ty| format!(": {ty}"));
        format!(
            "fn main() {{\n{lets} let y{ty} = ({{\n let mut c = 1\n{loop_text}\n }})\n print(y ?? 0)\n}}"
        )
    }
    let typed = |loop_text: &str| program(" let o: i64? = 2\n", Some("i64?"), loop_text);
    let untyped = |loop_text: &str| program(" let o: u8? = 200\n let v: u8 = 1\n", None, loop_text);
    let crossed = "outer: loop {\n if c == 0 { break 1 }\n c -= 1\n let mut d = 1\n loop {\n if d == 0 { break }\n d -= 1\n break outer None\n }\n}";
    let value_inside = "outer: loop {\n if c == 0 { break None }\n c -= 1\n let mut d = 1\n loop {\n if d == 0 { break }\n d -= 1\n break outer 1\n }\n}";
    let none_first = "outer: loop {\n let mut d = 1\n loop {\n if d == 0 { break }\n d -= 1\n if c == 2 { c = 1; break }\n break outer None\n }\n if c == 1 { c = 0; break 1 }\n break None\n}";
    let inner_loop = "loop {\n let mut d = 1\n loop {\n if d == 0 { break }\n d -= 1\n break\n }\n if c == 0 { break 1 }\n c -= 1\n break None\n}";
    let joined_to_any = "interface I {}\nstruct A {}\nextend A: I {}\n";
    let any_program = format!(
        "{joined_to_any}fn main() {{\n let a: any I = A()\n let y = ({{\n let mut c = 1\n{}\n }})\n print(1)\n}}",
        flat(&["A()", "a"])
    );
    let rows: Vec<(&str, String, bool, bool)> = vec![
        ("no loop", "fn main() {}".to_string(), false, false),
        ("1, None", typed(&flat(&["1", "None"])), true, false),
        (
            "Some(1), None",
            typed(&flat(&["Some(1)", "None"])),
            false,
            false,
        ),
        (
            "Some (1), None",
            typed(&flat(&["Some (1)", "None"])),
            false,
            false,
        ),
        (
            "Option.Some(1), None",
            typed(&flat(&["Option.Some(1)", "None"])),
            false,
            false,
        ),
        ("None, 1", typed(&flat(&["None", "1"])), true, false),
        (
            "None, 1, None",
            typed(&flat(&["None", "1", "None"])),
            true,
            false,
        ),
        ("o, 1, None", typed(&flat(&["o", "1", "None"])), true, false),
        ("1, o", typed(&flat(&["1", "o"])), true, false),
        ("1, Some(2)", typed(&flat(&["1", "Some(2)"])), true, false),
        (
            "an inner loop that no break leaves",
            typed(inner_loop),
            true,
            false,
        ),
        ("crossed", typed(crossed), false, true),
        (
            "crossed, the value inside",
            typed(value_inside),
            false,
            true,
        ),
        (
            "crossed, None first in the text",
            typed(none_first),
            false,
            true,
        ),
        (
            "a written u8?",
            program(" let o: u8? = 200\n", Some("u8?"), &flat(&["o", "6"])),
            true,
            false,
        ),
        ("untyped, o, 6", untyped(&flat(&["o", "6"])), true, false),
        (
            "untyped, o, Some(6)",
            untyped(&flat(&["o", "Some(6)"])),
            false,
            false,
        ),
        ("untyped, o, v", untyped(&flat(&["o", "v"])), true, false),
        (
            "untyped, Some(1), 2",
            untyped(&flat(&["Some(1)", "2"])),
            true,
            false,
        ),
        ("a join to any", any_program, true, false),
    ];
    for (row, source, widens, crosses) in rows {
        let mut walk = Walk::default();
        walk.program(&source);
        for (key, want) in [(WIDENS, widens), (CROSSES, crosses)] {
            assert_eq!(walk.seen.contains(key), want, "row `{row}`, key `{key}`");
        }
    }
}

/// GIVEN a program with one call of a method named `push`, on the receivers of the table
/// WHEN the walk reads it
/// THEN the key of a `push` that reads a place of a type that is no array, and the key of the
/// call of `pushed_value` are marked as the table says
#[test]
fn a_push_key_should_mark_what_the_checker_did() {
    let program = |statement: &str| {
        format!(
            "struct T {{\n _n: i64\n fn push(self, x: i64) -> i64 {{\n self._n + x\n }}\n}}\nstruct H {{\n held: T?\n kept: T\n}}\nenum E {{\n A\n fn push(self, x: i64) -> i64 {{ x }}\n}}\nfn mk() -> T {{ T(_n: 0) }}\nfn main() {{\n let t = T(_n: 0)\n let ts = [t]\n let maybe: T? = t\n let h = H(held: t, kept: t)\n let _ = h.held\n let _ = h.kept\n let mut xs = [1]\n let mut ys: [i64]? = [1]\n {statement}\n}}"
        )
    };
    let rows = [
        ("no call", "fn main() {}".to_string(), false, false),
        ("a class, on a local", program("t.push(1)"), true, false),
        (
            "a class, on an element",
            program("ts[0].push(1)"),
            true,
            false,
        ),
        (
            "a class, on a field",
            program("h.kept.push(1)"),
            true,
            false,
        ),
        (
            "a class, through ?. on a local",
            program("maybe?.push(1)"),
            false,
            true,
        ),
        (
            "a class, through ?. on a field",
            program("h.held?.push(1)"),
            false,
            true,
        ),
        (
            "a class, on a value that is no place",
            program("mk().push(1)"),
            false,
            false,
        ),
        ("an enum variant", program("E.A.push(1)"), false, false),
        ("an array, on a local", program("xs.push(1)"), false, false),
        (
            "an optional array, on a local",
            program("ys?.push(1)"),
            false,
            false,
        ),
    ];
    for (row, source, own, pushed) in rows {
        let mut walk = Walk::default();
        walk.program(&source);
        for (key, want) in [(OWN_PUSH, own), (PUSHED_VALUE, pushed)] {
            assert_eq!(walk.seen.contains(key), want, "row `{row}`, key `{key}`");
        }
    }
}

/// GIVEN whole programs, each with the points of `GAP_POINTS` that its check reaches and no others
/// WHEN the walk reads each program
/// THEN the keys of `GAP_POINTS` that it marks are those points: a point that fires on a near
/// program, or one that never fires, fails its row
#[test]
#[expect(clippy::too_many_lines, reason = "one table of whole programs")]
fn gap_point_keys_should_mark_what_the_checker_did() {
    let rows: Vec<(&str, &str, &[&str])> = vec![
        ("no generics", "fn main() {}", &[]),
        (
            "a bound waits for a later parameter",
            r"interface Source { type Item; fn next(self) -> Item }
interface Holds<Y> { type Item; fn held(self) -> Item }
struct Count: Source { type Item = i64; n: i64; fn next(self) -> Item { self.n } }
struct Twice: Convert<i64> { k: i64; fn convert(self) -> i64 { self.k * 2 } }
struct Pair: Holds<i64> { type Item = i64; k: i64; fn held(self) -> Item { self.k } }
fn chain<S: Holds<T.Item>, U: Convert<S.Item>, T: Source>(s: S, _t: T, u: U) -> [S.Item] { [s.held(), u.convert()] }
fn main() { print(chain(Pair(k: 5), Count(n: 6), Twice(k: 7))) }",
            &["Waits::lower", "written_interface"],
        ),
        (
            "a bound names an earlier parameter",
            r"interface Source { type Item; fn next(self) -> Item }
struct Count: Source { type Item = i64; n: i64; fn next(self) -> Item { self.n } }
struct Twice: Convert<i64> { k: i64; fn convert(self) -> i64 { self.k * 2 } }
fn after<S: Source, T: Convert<S.Item>>(s: S, t: T) -> [S.Item] { [s.next(), t.convert()] }
fn main() { print(after(Count(n: 1), Twice(k: 2))) }",
            &[],
        ),
        (
            "a bound names the parameter itself",
            r"interface Source { type Item; fn next(self) -> Item }
struct Both: Source, Convert<i64> { type Item = i64; n: i64; fn next(self) -> Item { self.n }; fn convert(self) -> i64 { self.n + 1 } }
fn own<S: Source & Convert<S.Item>>(s: S) -> S.Item { s.convert() }
fn main() { print(own(Both(n: 8))) }",
            &["written_interface"],
        ),
        (
            "written type arguments on a local, two conformances",
            r"interface Pick<T> { fn pick<U>(self, x: U) -> T }
struct K { d: i64 }
struct L { _d: i64 }
struct C {}
extend C: Pick<K> { fn pick<U>(self, x: U) -> K { K(d: [x].len()) } }
extend C: Pick<L> { fn pick<U>(self, x: U) -> L { L(_d: [x].len()) } }
fn take<T>(a: T, b: T) -> [T] { [a, b] }
fn main() { let c = C(); print(take(c.pick<i64>(1), K(d: 2))[0].d) }",
            &["path_method", "answered_by_several"],
        ),
        (
            "the same, one conformance",
            r"interface Pick<T> { fn pick<U>(self, x: U) -> T }
struct K { d: i64 }
struct C {}
extend C: Pick<K> { fn pick<U>(self, x: U) -> K { K(d: [x].len()) } }
fn take<T>(a: T, b: T) -> [T] { [a, b] }
fn main() { let c = C(); print(take(c.pick<i64>(1), K(d: 2))[0].d) }",
            &["path_method"],
        ),
        (
            "one conformance, no written type arguments",
            r"interface Pick<T> { fn pick<U>(self, x: U) -> T }
struct K { d: i64 }
struct C {}
extend C: Pick<K> { fn pick<U>(self, x: U) -> K { K(d: [x].len()) } }
fn take<T>(a: T, b: T) -> [T] { [a, b] }
fn main() { let c = C(); print(take(c.pick(1), K(d: 2))[0].d) }",
            &[],
        ),
        (
            "two conformances, no method type parameters",
            r"interface Pick<T> { fn pick(self, x: i64) -> T }
struct K { d: i64 }
struct L { _d: i64 }
struct C {}
extend C: Pick<K> { fn pick(self, x: i64) -> K { K(d: x) } }
extend C: Pick<L> { fn pick(self, x: i64) -> L { L(_d: x) } }
fn take<T>(a: T, b: T) -> [T] { [a, b] }
fn main() { let c = C(); print(take(c.pick(1), K(d: 2))[0].d) }",
            &[],
        ),
        (
            "two bounds answer one method",
            r"interface Conv<T> { fn conv(self) -> T }
struct K { d: i64 }
struct L { d: i64 }
struct P {}
extend P: Conv<K> { fn conv(self) -> K { K(d: 3) } }
extend P: Conv<L> { fn conv(self) -> L { L(d: 4) } }
fn two<T: Conv<K> & Conv<L>>(x: T) -> i64 { let k: K = x.conv(); let l: L = x.conv(); k.d + l.d }
fn main() { print(two(P())) }",
            &["requirement_result"],
        ),
        (
            "one bound answers it",
            r"interface Conv<T> { fn conv(self) -> T }
struct K { d: i64 }
struct P {}
extend P: Conv<K> { fn conv(self) -> K { K(d: 3) } }
fn one<T: Conv<K>>(x: T) -> i64 { let k: K = x.conv(); k.d }
fn main() { print(one(P())) }",
            &[],
        ),
        (
            "overlap test resolves a parameter",
            r"struct Cell<T> { value: T }
extend<T> Cell<T>: Convert<T> { fn convert(self) -> T { self.value } }
extend<U> Cell<U>: Convert<[U]> { fn convert(self) -> [U] { [self.value] } }
fn main() { let c = Cell(value: 1); let n: i64 = c.convert(); print(n) }",
            &["Unifier::resolve_all"],
        ),
        (
            "overlap test with no such parameter",
            r#"struct Cell<T> { value: T }
extend<T> Cell<T>: Convert<T> { fn convert(self) -> T { self.value } }
extend Cell<i64>: Convert<string> { fn convert(self) -> string { "c" } }
fn main() { let c = Cell(value: 1); let n: i64 = c.convert(); print(n) }"#,
            &[],
        ),
        (
            "an optional alias as a path",
            r"type M<T> = T?
fn main() { let n: M<i64> = M<i64>.None; print(n ?? 1); let s = M.Some(2); print(s ?? 1) }",
            &["optional_alias_path"],
        ),
        (
            "an optional alias with a plain `None`",
            r"type M<T> = T?
fn main() { let n: M<i64> = None; print(n ?? 1) }",
            &[],
        ),
        (
            "a pattern through a generic alias",
            r"type L<T> = [T]?
fn f(m: [i64]?) -> i64 { match m { L.Some(xs) => xs.len(); L.None => 0 } }
fn main() { print(f(Some([4]))) }",
            &["type_meets"],
        ),
        (
            "a pattern with plain `Some`",
            r"fn f(m: [i64]?) -> i64 { match m { Some(xs) => xs.len(); None => 0 } }
fn main() { print(f(Some([4]))) }",
            &[],
        ),
        (
            "an associated type bound in a recursive class",
            r"interface Step { type Next: Step; type Item }
struct End: Step { type Next = End; type Item = i64 }
struct On<T: Step>: Step { type Next = On<T.Next>; type Item = i64 }
struct At<T: Step> { v: T.Item }
fn main() { print(At<On<End>>(v: 1).v) }",
            &["assoc_conforms"],
        ),
        (
            "the same with no such class",
            r"interface Step { type Next: Step; type Item }
struct End: Step { type Next = End; type Item = i64 }
struct At<T: Step> { v: T.Item }
fn main() { print(At<End>(v: 1).v) }",
            &[],
        ),
        (
            "a generic class's list inherits through an `extend` block",
            r"interface Same { fn same(self, o: Self) -> bool }
interface Less: Same { fn less(self, o: Self) -> bool }
struct Rack<T: Less>: Less { v: T; fn less(self, o: Self) -> bool { self.v.less(o.v) } }
extend<T: Less> Rack<T>: Same { fn same(self, o: Self) -> bool { self.v.same(o.v) } }
struct Num: Less { n: i64; fn same(self, o: Num) -> bool { self.n == o.n }; fn less(self, o: Num) -> bool { self.n < o.n } }
fn same<T: Same>(a: T) -> bool { a.same(a) }
fn main() { print(same(Rack(v: Num(n: 1)))) }",
            &["listed_inheritance"],
        ),
        (
            "the generic class gives both itself",
            r"interface Same { fn same(self, o: Self) -> bool }
interface Less: Same { fn less(self, o: Self) -> bool }
struct Rack<T: Less>: Less { v: T; fn same(self, o: Self) -> bool { self.v.same(o.v) }; fn less(self, o: Self) -> bool { self.v.less(o.v) } }
struct Num: Less { n: i64; fn same(self, o: Num) -> bool { self.n == o.n }; fn less(self, o: Num) -> bool { self.n < o.n } }
fn same<T: Same>(a: T) -> bool { a.same(a) }
fn main() { print(same(Rack(v: Num(n: 1)))) }",
            &[],
        ),
        (
            "a parameter waits on an unbound callee type",
            r"struct Two<A, B> { _a: [A]; _b: B }
fn res<E: Error>() -> Result<i64, E> { Ok(7) }
fn empty<X>() -> Two<X, bool> { Two(_a: [], _b: true) }
fn wait<T>(_c: Two<T, bool>, _d: Result<T, string>) -> i64 { 1 }
fn main() { print(wait(empty(), res())) }",
            &[],
        ),
        (
            "the same with a callee that is not generic",
            r"struct Two<A, B> { _a: [A]; _b: B }
fn res<E: Error>() -> Result<i64, E> { Ok(7) }
fn empty() -> Two<i64, bool> { Two(_a: [], _b: true) }
fn wait<T>(_c: Two<T, bool>, _d: Result<T, string>) -> i64 { 1 }
fn main() { print(wait(empty(), res())) }",
            &[],
        ),
        (
            "the bound parameter is itself optional under a hint",
            r"fn wide<T>(a: T, _b: T?) -> T { a }
fn main() { let w: u8? = wide(1, Some(Some(2))); print(w ?? 0) }",
            &[],
        ),
        (
            "the same value, a plain payload",
            r"fn wide<T>(a: T, _b: T?) -> T { a }
fn main() { let w: u8? = wide(1, Some(2)); print(w ?? 0) }",
            &[],
        ),
        (
            "alias over a bounded class",
            r"interface Shown { fn shown(self) -> i64 }
struct Made: Shown { fn shown(self) -> i64 { 1 } }
struct Bound<T: Shown> { value: T }
type A<T> = Bound<T>
fn main() { let b: A<Made> = Bound(value: Made()); print(b.value.shown()) }",
            &["make_check keeps an applied type"],
        ),
        (
            "alias over `any Of<T>`",
            r"interface Of<T> { fn of(self) -> T }
struct One: Of<i64> { fn of(self) -> i64 { 1 } }
type A<T> = any Of<T>
fn main() { let a: A<i64> = One(); print(a.of()) }",
            &["make_check keeps an any"],
        ),
        (
            "alias over `S.Name`",
            r"interface Named { type Name }
struct Has: Named { type Name = i64 }
type A<S> = [S.Name]
fn main() { let xs: A<Has> = [1]; print(xs) }",
            &["make_check keeps a conformance"],
        ),
        (
            "aliases with a parameter and no check to keep",
            r"struct Box<T> { value: T }
type A<T> = Box<T>
type L<T> = [T]
fn main() { let b: A<i64> = Box(value: 1); let xs: L<i64> = [2]; print(b.value); print(xs) }",
            &[],
        ),
        (
            "alias over a bounded class, no parameter",
            r"interface Shown { fn shown(self) -> i64 }
struct Made: Shown { fn shown(self) -> i64 { 1 } }
struct Bound<T: Shown> { value: T }
type A = Bound<Made>
fn main() { let b: A = Bound(value: Made()); print(b.value.shown()) }",
            &[],
        ),
        (
            "alias over `any`, no parameter",
            r"interface Of<T> { fn of(self) -> T }
struct One: Of<i64> { fn of(self) -> i64 { 1 } }
type A = any Of<i64>
fn main() { let a: A = One(); print(a.of()) }",
            &[],
        ),
        (
            "a `Some` of an object before an `any` branch",
            r"interface Seen { fn seen(self) -> i64 }
struct Eye: Seen { v: i64; fn seen(self) -> i64 { self.v } }
struct Lid: Seen { v: i64; fn seen(self) -> i64 { self.v } }
fn main() { let a: any Seen = Eye(v: 1); let c = [1].len() == 2; let j = if c { Some(Eye(v: 2)) } else { a }; print((j ?? a).seen()) }",
            &[],
        ),
        (
            "a `Some` of an object after an `any` branch",
            r"interface Seen { fn seen(self) -> i64 }
struct Eye: Seen { v: i64; fn seen(self) -> i64 { self.v } }
struct Lid: Seen { v: i64; fn seen(self) -> i64 { self.v } }
fn main() { let a: any Seen = Eye(v: 1); let c = [1].len() == 2; let j = if c { a } else { Some(Eye(v: 2)) }; print((j ?? a).seen()) }",
            &[],
        ),
        (
            "a `None` between a `Some` of an object and an `any` branch",
            r"interface Seen { fn seen(self) -> i64 }
struct Eye: Seen { v: i64; fn seen(self) -> i64 { self.v } }
struct Lid: Seen { v: i64; fn seen(self) -> i64 { self.v } }
fn main() {
    let a: any Seen = Eye(v: 1)
    let j = match [1].len() {
        0 => Some(Eye(v: 2))
        1 => None
        _ => a
    }
    print((j ?? a).seen())
}",
            &[],
        ),
        (
            "a `None` after an `any` branch",
            r"interface Seen { fn seen(self) -> i64 }
struct Eye: Seen { v: i64; fn seen(self) -> i64 { self.v } }
struct Lid: Seen { v: i64; fn seen(self) -> i64 { self.v } }
fn main() { let a: any Seen = Eye(v: 1); let c = [1].len() == 2; let j = if c { a } else { None }; print((j ?? a).seen()) }",
            &[],
        ),
        (
            "an object joins an `any` branch",
            r"interface Seen { fn seen(self) -> i64 }
struct Eye: Seen { v: i64; fn seen(self) -> i64 { self.v } }
struct Lid: Seen { v: i64; fn seen(self) -> i64 { self.v } }
fn main() { let a: any Seen = Eye(v: 1); let c = [1].len() == 2; let j = if c { a } else { Eye(v: 2) }; print(j.seen()) }",
            &[],
        ),
        (
            "a hinted `Some` of another object beside an `any`",
            r"interface Seen { fn seen(self) -> i64 }
struct Eye: Seen { v: i64; fn seen(self) -> i64 { self.v } }
struct Lid: Seen { v: i64; fn seen(self) -> i64 { self.v } }
fn main() { let a: any Seen = Eye(v: 1); let c = [1].len() == 2; let j = if c { Some(Eye(v: 2)) } else { if c { Some(Lid(v: 3)) } else { a } }; print((j ?? a).seen()) }",
            &[],
        ),
        (
            "branches of two objects beside an `any` branch",
            r"interface Seen { fn seen(self) -> i64 }
struct Eye: Seen { v: i64; fn seen(self) -> i64 { self.v } }
struct Lid: Seen { v: i64; fn seen(self) -> i64 { self.v } }
fn main() { let a: any Seen = Eye(v: 1); let c = [1].len() == 2; let j = if c { a } else { if c { Eye(v: 2) } else { Lid(v: 3) } }; print(j.seen()) }",
            &[],
        ),
        (
            "branches of one object beside an `any` branch",
            r"interface Seen { fn seen(self) -> i64 }
struct Eye: Seen { v: i64; fn seen(self) -> i64 { self.v } }
struct Lid: Seen { v: i64; fn seen(self) -> i64 { self.v } }
fn main() { let a: any Seen = Eye(v: 1); let c = [1].len() == 2; let j = if c { a } else { if c { Eye(v: 2) } else { Eye(v: 3) } }; print(j.seen()) }",
            &[],
        ),
        (
            "breaks of two objects beside an `any` branch",
            r"interface Seen { fn seen(self) -> i64 }
struct Eye: Seen { v: i64; fn seen(self) -> i64 { self.v } }
struct Lid: Seen { v: i64; fn seen(self) -> i64 { self.v } }
fn main() {
let a: any Seen = Eye(v: 1); let c = [1].len() == 2;
let j = if c { a } else {
    let mut left = 1
    loop {
        if left == 0 { break Eye(v: 2) }
        left -= 1
        break Lid(v: 3)
    }
}
print(j.seen())
}",
            &[],
        ),
        (
            "an array of objects beside an array of `any`",
            r"interface Seen { fn seen(self) -> i64 }
struct Eye: Seen { v: i64; fn seen(self) -> i64 { self.v } }
struct Lid: Seen { v: i64; fn seen(self) -> i64 { self.v } }
fn main() { let a: any Seen = Eye(v: 1); let c = [1].len() == 2; let j = if c { [a] } else { [Eye(v: 2), Lid(v: 3)] }; print(j[0].seen()) }",
            &[],
        ),
        (
            "an array of integers beside an array of integers",
            r"fn main() { let c = [1].len() == 2; let j = if c { [1] } else { [2] }; print(j) }",
            &[],
        ),
        (
            "an object after an `any` element",
            r"interface Seen { fn seen(self) -> i64 }
struct Eye: Seen { v: i64; fn seen(self) -> i64 { self.v } }
struct Lid: Seen { v: i64; fn seen(self) -> i64 { self.v } }
fn main() { let a: any Seen = Eye(v: 1); let c = [1].len() == 2; let j = [a, Eye(v: 2)]; print(j[0].seen()) }",
            &[],
        ),
        (
            "an object before an `any` element",
            r"interface Seen { fn seen(self) -> i64 }
struct Eye: Seen { v: i64; fn seen(self) -> i64 { self.v } }
struct Lid: Seen { v: i64; fn seen(self) -> i64 { self.v } }
fn main() { let a: any Seen = Eye(v: 1); let c = [1].len() == 2; let j = [Eye(v: 2), a]; print(j[0].seen()) }",
            &[],
        ),
        (
            "`dbg` of a parameter in a generic function",
            r"fn s<T: Display>(x: T) -> T { dbg(x) }
fn main() { print(s(1)) }",
            &["a dbg in a generic function"],
        ),
        (
            "`dbg` of an enum of a parameter in a generic function",
            r"enum L<T> { Leaf(T) }
fn s<T: Display>(x: T) { let _ = dbg(L.Leaf(x)) }
fn main() { s(1) }",
            &[
                "a dbg in a generic function",
                "a dbg of an enum in a generic function",
            ],
        ),
        (
            "`dbg` in a function that is not generic",
            r"fn main() { print(dbg(1)) }",
            &[],
        ),
        (
            "an `any` conversion in a generic function",
            r"interface Seen { fn seen(self) -> i64 }
struct Eye: Seen { v: i64; fn seen(self) -> i64 { self.v } }
struct Lid: Seen { v: i64; fn seen(self) -> i64 { self.v } }
fn b<T: Seen>(x: T) -> any Seen { x }
fn main() { print(b(Eye(v: 1)).seen()) }",
            &["an any conversion in a generic function"],
        ),
        (
            "a `never` part in a string literal",
            r#"fn main() {
    let c = [1].len() == 2
    if c {
        "a{panic("x")}"
    }
}"#,
            &["never_at for a part of a string"],
        ),
        (
            "an integer part in a string literal",
            r#"fn main() { print("a{1}") }"#,
            &[],
        ),
        (
            "an `any` conversion in a function that is not generic",
            r"interface Seen { fn seen(self) -> i64 }
struct Eye: Seen { v: i64; fn seen(self) -> i64 { self.v } }
struct Lid: Seen { v: i64; fn seen(self) -> i64 { self.v } }
fn b(x: Eye) -> any Seen { x }
fn main() { print(b(Eye(v: 1)).seen()) }",
            &[],
        ),
        (
            "a generic call takes its type from an `any` beside it",
            r"interface Seen { fn seen(self) -> i64 }
struct Owl: Seen { v: i64; fn seen(self) -> i64 { self.v } }
struct Fin: Seen { v: i64; fn seen(self) -> i64 { self.v + 2 } }
fn pick<T>(a: T, _b: T) -> T { a }
fn main() { let o: any Seen = Owl(v: 1); let c = [1].len() == 2; let j = if c { o } else { pick(Fin(v: 2), Owl(v: 3)) }; print(j.seen()) }",
            &["settle_open"],
        ),
        (
            "a generic call of one struct beside an `any`",
            r"interface Seen { fn seen(self) -> i64 }
struct Owl: Seen { v: i64; fn seen(self) -> i64 { self.v } }
fn pick<T>(a: T, _b: T) -> T { a }
fn main() { let o: any Seen = Owl(v: 1); let c = [1].len() == 2; let j = if c { o } else { pick(Owl(v: 2), Owl(v: 3)) }; print(j.seen()) }",
            &[],
        ),
        (
            "a `unit` beside an open optional",
            r"fn fnone<T>() -> T? { None }
fn blank() {}
fn main() { print(fnone() == blank()) }",
            &["open_any"],
        ),
        (
            "an optional beside an optional",
            r"fn fnone<T>() -> T? { None }
fn main() { let n: i64? = None; print(fnone() == n) }",
            &[],
        ),
        (
            "a generic method waits for its type in an argument",
            r"struct Sw { fn nothing<T>(self) -> T? { None } }
fn pick<T>(a: T, _b: T) -> T { a }
fn main() { let n: i64? = pick(Sw().nothing(), 1); print(n ?? 0) }",
            &["own_params"],
        ),
        (
            "a generic method with written type arguments",
            r"struct Sw { fn nothing<T>(self) -> T? { None } }
fn main() { let n: i64? = Sw().nothing<i64>(); print(n ?? 0) }",
            &["path_method"],
        ),
        (
            "a bound takes a type argument, a generic `mut self` method",
            r"interface Put<V> { fn put<U>(mut self, v: V, u: U) -> U }
struct Slot<T>: Put<T> { v: T; fn put<U>(mut self, v: T, u: U) -> U { self.v = v; u } }
fn bump<T: Put<i64>>(mut t: T) -> bool { t.put(5, true) }
fn main() { let mut s = Slot(v: 1); print(bump(mut s)); print(s.v) }",
            &["unknown_param"],
        ),
        (
            "the same method, called on the struct",
            r"interface Put<V> { fn put<U>(mut self, v: V, u: U) -> U }
struct Slot<T>: Put<T> { v: T; fn put<U>(mut self, v: T, u: U) -> U { self.v = v; u } }
fn main() { let mut s = Slot(v: 1); print(s.put(5, true)); print(s.v) }",
            &[],
        ),
        (
            "an argument at an associated type that the join decides",
            r"interface Source { type Item; fn next(self) -> Item }
struct Bit: Source { type Item = bool; v: bool; fn next(self) -> bool { self.v } }
fn put<S: Source>(_v: S.Item) -> S? { None }
fn main() { let c = [1].len() == 2; let b: Bit? = if c { Bit(v: true) } else { None }; print([put(loop { break true }), b].len()) }",
            &["put_back"],
        ),
        (
            "an argument at an associated type with a written type argument",
            r"interface Source { type Item; fn next(self) -> Item }
struct Bit: Source { type Item = bool; v: bool; fn next(self) -> bool { self.v } }
fn put<S: Source>(_v: S.Item) -> S? { None }
fn main() { let b: Bit? = put<Bit>(true); print(b == None) }",
            &[],
        ),
        (
            "an associated type bound names a member that comes later",
            r"interface Holds<Y> { type Item; fn gets(self) -> Item }
struct Boxed: Holds<i64> { type Item = i64; k: i64; fn gets(self) -> Item { self.k } }
struct Wrap: Holds<Boxed> { type Item = Boxed; b: Boxed; fn gets(self) -> Item { self.b } }
struct Out: Convert<Boxed> { k: i64; fn convert(self) -> Boxed { Boxed(k: self.k) } }
interface Members {
    type C: Convert<Self.A.Item>
    type B: Holds<i64>
    type A: Holds<Self.B>
    fn get_a(self) -> Self.A.Item
    fn read_c(self, c: Self.C) -> i64
}
struct Membered: Members {
    type C = Out
    type B = Boxed
    type A = Wrap
    fn get_a(self) -> Boxed { Boxed(k: 12) }
    fn read_c(self, c: Out) -> i64 { c.convert().k }
}
fn members<T: Members>(o: T, c: T.C) -> i64 { o.read_c(c) }
fn main() { print(members(Membered(), Out(k: 99))) }",
            &["assoc_entry_matches", "written_interface"],
        ),
        (
            "an associated type bound names no member",
            r"interface Holds<Y> { type Item; fn gets(self) -> Item }
struct Boxed: Holds<i64> { type Item = i64; k: i64; fn gets(self) -> Item { self.k } }
struct Wrap: Holds<Boxed> { type Item = Boxed; b: Boxed; fn gets(self) -> Item { self.b } }
struct Out: Convert<Boxed> { k: i64; fn convert(self) -> Boxed { Boxed(k: self.k) } }
interface Members {
    type C: Convert<Boxed>
    type A: Holds<Boxed>
    fn read_c(self, c: Self.C) -> i64
}
struct Membered: Members {
    type C = Out
    type A = Wrap
    fn read_c(self, c: Out) -> i64 { c.convert().k }
}
fn members<T: Members>(o: T, c: T.C) -> i64 { o.read_c(c) }
fn main() { print(members(Membered(), Out(k: 99))) }",
            &[],
        ),
        (
            "an associated type bound names a member that comes earlier",
            r"interface Holds<Y> { type Item; fn gets(self) -> Item }
struct Boxed: Holds<i64> { type Item = i64; k: i64; fn gets(self) -> Item { self.k } }
struct Wrap: Holds<Boxed> { type Item = Boxed; b: Boxed; fn gets(self) -> Item { self.b } }
struct Out: Convert<Boxed> { k: i64; fn convert(self) -> Boxed { Boxed(k: self.k) } }
interface Members {
    type B: Holds<i64>
    type A: Holds<Self.B>
    type C: Convert<Self.A.Item>
    fn get_a(self) -> Self.A.Item
    fn read_c(self, c: Self.C) -> i64
}
struct Membered: Members {
    type B = Boxed
    type A = Wrap
    type C = Out
    fn get_a(self) -> Boxed { Boxed(k: 12) }
    fn read_c(self, c: Out) -> i64 { c.convert().k }
}
fn members<T: Members>(o: T, c: T.C) -> i64 { o.read_c(c) }
fn main() { print(members(Membered(), Out(k: 99))) }",
            &["written_interface"],
        ),
        (
            "a parameter bound names a member of Self",
            r"interface Holds<Y> { type Item; fn gets(self) -> Item }
struct Boxed: Holds<i64> { type Item = i64; k: i64; fn gets(self) -> Item { self.k } }
struct Wrap: Holds<Boxed> { type Item = Boxed; b: Boxed; fn gets(self) -> Item { self.b } }
struct Out: Convert<Boxed> { k: i64; fn convert(self) -> Boxed { Boxed(k: self.k) } }
interface Scored<U: Convert<Self.A.Item>> {
    type B: Holds<i64>
    type A: Holds<Self.B>
    fn combine(self, u: U) -> Self.A.Item
    fn score(self, x: Self.A.Item) -> i64
}
struct Scorer: Scored<Out> {
    type B = Boxed
    type A = Wrap
    fn combine(self, u: Out) -> Boxed { u.convert() }
    fn score(self, x: Boxed) -> i64 { x.gets() }
}
fn scored<U: Convert<P.A.Item>, P: Scored<U>>(p: P, u: U) -> i64 { p.score(p.combine(u)) }
fn main() { print(scored(Scorer(), Out(k: 7))) }",
            &[
                "assoc_entry_matches",
                "resolve_deferred_self_entry",
                "written_interface",
            ],
        ),
        (
            "a parameter bound names no member of Self",
            r"interface Holds<Y> { type Item; fn gets(self) -> Item }
struct Boxed: Holds<i64> { type Item = i64; k: i64; fn gets(self) -> Item { self.k } }
struct Wrap: Holds<Boxed> { type Item = Boxed; b: Boxed; fn gets(self) -> Item { self.b } }
struct Out: Convert<Boxed> { k: i64; fn convert(self) -> Boxed { Boxed(k: self.k) } }
interface Scored<U: Convert<Boxed>> {
    type A: Holds<Boxed>
    fn combine(self, u: U) -> Boxed
}
struct Scorer: Scored<Out> {
    type A = Wrap
    fn combine(self, u: Out) -> Boxed { u.convert() }
}
fn scored<U: Convert<Boxed>, P: Scored<U>>(p: P, u: U) -> i64 { p.combine(u).k }
fn main() { print(scored(Scorer(), Out(k: 7))) }",
            &[],
        ),
        (
            "Some wraps a method call that picks by context",
            r"interface GapGetI { fn get(self, n: i64) -> i64 }
interface GapGetB { fn get(self, n: i64) -> bool }
struct GapGet {}
extend GapGet: GapGetI { fn get(self, n: i64) -> i64 { n } }
extend GapGet: GapGetB { fn get(self, n: i64) -> bool { n > 0 } }
fn id<T>(x: T) -> T { x }
fn main() {
    let x: i64?? = id(Some(GapGet().get(1)))
    let b: bool = GapGet().get(1)
    print(x == None)
    print(b)
}",
            &["Makes::some"],
        ),
        (
            "Option.Some wraps a method call that picks by context",
            r"interface GapGetI { fn get(self, n: i64) -> i64 }
interface GapGetB { fn get(self, n: i64) -> bool }
struct GapGet {}
extend GapGet: GapGetI { fn get(self, n: i64) -> i64 { n } }
extend GapGet: GapGetB { fn get(self, n: i64) -> bool { n > 0 } }
fn id<T>(x: T) -> T { x }
fn main() {
    let x: i64?? = id(Option.Some(GapGet().get(1)))
    let b: bool = GapGet().get(1)
    print(x == None)
    print(b)
}",
            &["Makes::some"],
        ),
        (
            "Some wraps a struct constructor at a parameter that names two type parameters",
            r"struct Val<A, B> { a: A; _b: B }
fn some_opt<A, B>(p: Val<A, B>?) -> A? {
    if let Some(q) = p {
        Some(q.a)
    } else {
        None
    }
}
fn main() {
    let x: u8? = some_opt(Some(Val(a: 5, _b: true)))
    print(x ?? 0)
}",
            &[],
        ),
        (
            "open integer literal beside an f64 checks closed_int",
            "fn main() {\n    let _ = 1 + 1.5\n}",
            &["Table::closed_int"],
        ),
        (
            "two integer literals do not check closed_int",
            "fn main() {\n    let _ = 1 + 2\n}",
            &[],
        ),
        (
            "unused expression statement emits W0004",
            "fn main() {\n    1 + 2\n}",
            &["Checker::emit_unused"],
        ),
        (
            "deferred format spec and string plus on open local settle after push",
            "fn main() {\n    let mut a = []\n    if false { print(\"{a[0]:5}\"); print(a[0] + a[0]) }\n    a.push(\"a\")\n}",
            &["finish_deferred_formats", "finish_deferred_ops"],
        ),
        (
            "typed array format spec and string plus do not defer",
            "fn main() {\n    let mut a: [string] = []\n    if false { print(\"{a[0]:5}\"); print(a[0] + a[0]) }\n    a.push(\"a\")\n}",
            &[],
        ),
        (
            "unit function returning a unit value calls unify_unit_return",
            "fn g() {}\nfn f() {\n    return g()\n}\nfn main() {\n    f()\n}",
            &["unify_unit_return"],
        ),
        (
            "bare return in a unit function does not call unify_unit_return",
            "fn f() {\n    return\n}\nfn main() {\n    f()\n}",
            &[],
        ),
        (
            "open generic struct calling a function field marks function_field",
            r#"struct GapFnBox<T> {
    xs: [T]
    cb: (i64) -> i64
}
fn gap_fn_inc(x: i64) -> i64 { x + 1 }
fn main() {
    let mut b = GapFnBox(xs: [], cb: gap_fn_inc)
    let out = b.cb(1)
    b.xs.push("a")
    print("{out} {b.xs.len()}")
}"#,
            &["function_field"],
        ),
        (
            "closed non-generic struct calling a function field does not mark function_field",
            "struct Box {\n    cb: (i64) -> i64\n}\nfn inc(x: i64) -> i64 { x + 1 }\nfn main() {\n    let b = Box(cb: inc)\n    print(b.cb(1))\n}",
            &[],
        ),
        (
            "open generic struct calling its own method does not mark function_field",
            r#"struct Box<T> {
    xs: [T]
    fn cb(self, x: i64) -> i64 { x + 1 }
}
fn main() {
    let mut b = Box(xs: [])
    let out = b.cb(1)
    b.xs.push("a")
    print("{out} {b.xs.len()}")
}"#,
            &[],
        ),
        (
            "open generic struct calling a conformance method does not mark function_field",
            r#"interface I {
    fn cb(self, x: i64) -> i64
}
struct Box<T> {
    xs: [T]
}
extend<T> Box<T>: I {
    fn cb(self, x: i64) -> i64 { x + 1 }
}
fn main() {
    let mut b = Box(xs: [])
    let out = b.cb(1)
    b.xs.push("a")
    print("{out} {b.xs.len()}")
}"#,
            &[],
        ),
    ];
    for (row, source, want) in rows {
        let seen = marked(source);
        let mut got: Vec<&str> = (GAP_POINTS.iter().copied())
            .filter(|point| seen.contains(&gap_key(point)))
            .collect();
        got.sort_unstable();
        let mut want = want.to_vec();
        want.sort_unstable();
        assert_eq!(got, want, "row `{row}`");
    }
}

/// The points of lowering and of the runtime that the forms of `LOWERING_GAP_ITEMS` reach.
/// `lowered` marks a point by a needle in the printed module, or by a counter when the module
/// cannot show it.
const LOWERING_POINTS: &[&str] = &[
    "box reuse",
    "layered box compare",
    "main args",
    "words count",
    "string chain",
    "tail argument",
    "owned move-only value thunk",
    "borrow adapter",
    "prelude operand",
];

/// The key that marks `point` of `LOWERING_POINTS`.
fn lowering_key(point: &str) -> String {
    format!("reach: the compiler reaches `{point}`")
}

/// The points of `LOWERING_POINTS` that the build of `source` marks. It builds the module as
/// `codegen::tests::compiled` does. A counter proves that its function ran. An IR needle matches
/// one kind of line. So no text of the program can match it, such as a string constant or the name
/// of a user function.
fn lowered(source: &str) -> FxHashSet<&'static str> {
    STRING_CHAIN_LINKS.set(0);
    TAIL_ARGUMENTS.set(0);
    LEN_WORDS.set(0);
    VALUE_THUNK_COPIES.set(0);
    BORROW_ADAPTER_COPIES.set(0);
    PRELUDE_OPERANDS.set(0);
    let (program, diagnostics) = crate::front_end::checked(source);
    let program = program.unwrap_or_else(|| panic!("{diagnostics:?}\n{source}"));
    let program = crate::mono::instantiate(program).unwrap_or_else(|found| panic!("{found:?}"));
    let mir = crate::mir::build(&program);
    let machine = target_machine(OptLevel::O0).expect("the host should be a target");
    let context = Context::create();
    let module = compile(
        &context,
        &program,
        &mir,
        "test.sisu",
        source,
        &machine,
        OptLevel::O0,
        false,
    );
    let ir = module.print_to_string().to_string();
    // A `define` line of a helper. A string constant is a line that starts with `@`.
    let defines = |name: &str| {
        (ir.lines()).any(|line| line.starts_with("define") && line.contains(&format!("@{name}")))
    };
    // A block label starts its line. A string constant starts with `@`, and a branch is indented.
    let label = |name: &str| ir.lines().any(|line| line.starts_with(name));
    // A call of the runtime function. A user function is `@sisu.<name>`, and a string constant
    // starts with `@`, so neither is an indented line that holds `call` and `@sisu_args_len(`.
    let calls_args_len = (ir.lines()).any(|line| {
        line.starts_with(' ') && line.contains("call ") && line.contains("@sisu_args_len(")
    });
    let mut marked = FxHashSet::default();
    for (point, hit) in [
        ("box reuse", defines("sisu_rc.reuse.")),
        ("layered box compare", label("layer.flags")),
        ("main args", calls_args_len),
        ("words count", LEN_WORDS.get() > 0),
        ("string chain", STRING_CHAIN_LINKS.get() > 0),
        ("tail argument", TAIL_ARGUMENTS.get() > 0),
        ("owned move-only value thunk", VALUE_THUNK_COPIES.get() > 0),
        ("borrow adapter", BORROW_ADAPTER_COPIES.get() > 0),
        ("prelude operand", PRELUDE_OPERANDS.get() > 0),
    ] {
        if hit {
            marked.insert(point);
        }
    }
    marked
}

/// GIVEN whole programs, each with the points of `LOWERING_POINTS` that its build reaches and no
/// others
/// WHEN the build reads each program
/// THEN the points that it marks are those points: a point that a near program marks, or one that
/// no program marks, fails its row
#[test]
#[expect(clippy::too_many_lines, reason = "one table of whole programs")]
fn lowering_points_should_mark_what_the_compiler_did() {
    let term = "enum GapTerm {
    Num(i64)
    Neg(GapTerm)
}
";
    let rows: Vec<(&str, String, &[&str])> = vec![
        ("no lowering form", "fn main() {}".to_string(), &[]),
        (
            "a match builds the enum from its parts",
            format!(
                "{term}fn gap_flip(e: GapTerm) -> GapTerm {{
    match e {{
        Neg(x) => GapTerm.Neg(gap_flip(x))
        other => other
    }}
}}
fn gap_depth(e: GapTerm) -> i64 {{
    match e {{
        Num(n) => n
        Neg(x) => 1 + gap_depth(x)
    }}
}}
fn main() {{ print(gap_depth(gap_flip(GapTerm.Neg(GapTerm.Num(1))))) }}"
            ),
            &["box reuse"],
        ),
        (
            "a match takes the enum apart and builds nothing",
            format!(
                "{term}fn gap_unwrap(e: GapTerm) -> GapTerm {{
    match e {{
        Neg(x) => x
        other => other
    }}
}}
fn main() {{
    let t = gap_unwrap(GapTerm.Neg(GapTerm.Num(1)))
    print(t == GapTerm.Num(1))
}}"
            ),
            &[],
        ),
        (
            "== on a variant that holds Self??",
            "enum GapLayered {
    End
    Next(GapLayered??)
}
fn main() { print(GapLayered.Next(Some(Some(GapLayered.End))) == GapLayered.Next(None)) }"
                .to_string(),
            &["layered box compare"],
        ),
        (
            "== on a variant that holds Self?",
            "enum GapLayered {
    End
    Next(GapLayered?)
}
fn main() { print(GapLayered.Next(Some(GapLayered.End)) == GapLayered.Next(None)) }"
                .to_string(),
            &[],
        ),
        (
            "main takes args",
            "fn main(a: [string]) { print(a.len()) }".to_string(),
            &["main args"],
        ),
        (
            "a string constant spells the define of a reuse helper",
            r#"fn main() { print("define internal ptr @sisu_rc.reuse.GapTerm(") }"#.to_string(),
            &[],
        ),
        (
            "a chain of three values with a written less",
            "struct Gn: Ord {
    n: i64
    fn eq(self, o: Gn) -> bool { self.n == o.n }
    fn less(self, o: Gn) -> bool { self.n < o.n }
}
fn gap_sorted<T: Ord>(a: T, b: T, c: T) -> bool { a < b < c }
fn main() { print(gap_sorted(Gn(n: 1), Gn(n: 2), Gn(n: 3))) }"
                .to_string(),
            &[],
        ),
        (
            "a tail call passes only literals",
            "fn t(n: i64) -> i64 {
    if n == 0 { return 0 }
    t(0)
}
fn main() { print(t(1)) }"
                .to_string(),
            &[],
        ),
        (
            "a string constant spells layer.flags",
            r#"fn main() { print("layer.flags") }"#.to_string(),
            &[],
        ),
        (
            "a string constant spells the call of sisu_args_len",
            r#"fn main() { print("  %0 = call i64 @sisu_args_len(i32 %1)") }"#.to_string(),
            &[],
        ),
        (
            "a user function is named sisu_args_len",
            "fn sisu_args_len() -> i64 { 7 }
fn main() { print(sisu_args_len()) }"
                .to_string(),
            &[],
        ),
        (
            "a string constant spells the drain of GapHen",
            r#"fn main() { print("define internal void @sisu_rc.drain.GapHen(") }"#.to_string(),
            &[],
        ),
        (
            "a recursive enum is named GapHen",
            "enum GapHen {
    End
    Next(GapHen)
}
fn main() {
    let h = GapHen.Next(GapHen.End)
    print(h == GapHen.End)
}"
            .to_string(),
            &[],
        ),
        (
            "two structs hold each other optionally",
            "struct GapHen {
    egg: GapEgg?
}
struct GapEgg {
    _hen: GapHen?
}
fn main() {
    let gap_hen = GapHen(egg: GapEgg(_hen: None))
    print(gap_hen.egg == None)
}"
            .to_string(),
            &[],
        ),
        (
            "a class holds itself",
            "struct GapHen {
    egg: GapHen?
}
fn main() {
    let gap_hen = GapHen(egg: None)
    print(gap_hen.egg == None)
}"
            .to_string(),
            &[],
        ),
        (
            "the word count of a string",
            r#"fn main() { print("a b".words().len()) }"#.to_string(),
            &["words count"],
        ),
        (
            "the words of a string",
            r#"fn main() { print("a b".words()) }"#.to_string(),
            &[],
        ),
        (
            "a chain of three strings in a generic function",
            r#"fn gap_sorted<T: Ord>(a: T, b: T, c: T) -> bool { a < b < c }
fn main() { print(gap_sorted("a", "b", "c")) }"#
                .to_string(),
            &["string chain"],
        ),
        (
            "a chain of three concrete strings",
            r#"fn main() { print("a" < "b" < "c") }"#.to_string(),
            &[],
        ),
        (
            "a chain of three numbers in a generic function",
            "fn gap_sorted<T: Ord>(a: T, b: T, c: T) -> bool { a < b < c }
fn main() { print(gap_sorted(1, 2, 3)) }"
                .to_string(),
            &[],
        ),
        (
            "a link of two strings in a generic function",
            r#"fn gap_less<T: Ord>(a: T, b: T) -> bool { a < b }
fn main() { print(gap_less("a", "b")) }"#
                .to_string(),
            &[],
        ),
        (
            "a tail call passes a named argument",
            r#"fn gap_tail(s: string, n: i64) -> string {
    if n == 0 { return s }
    gap_tail(s, n - 1)
}
fn main() { print(gap_tail("t", 2)) }"#
                .to_string(),
            &["tail argument"],
        ),
        (
            "a self call is no tail call",
            r#"fn c(s: string, n: i64) -> i64 {
    if n == 0 { return s.len() }
    1 + c(s, n - 1)
}
fn main() { print(c("t", 2)) }"#
                .to_string(),
            &[],
        ),
        (
            "a function value wraps an owned plain move-only parameter",
            r#"struct GapMoveFile: NoCopy {
    name: string
}
enum GapMoveRes {
    Good(f: GapMoveFile)
    Bad(s: string)
}
fn gap_move_show(r: GapMoveRes) -> string {
    match r {
        GapMoveRes.Good(f) => f.name
        GapMoveRes.Bad(s) => s
    }
}
fn gap_move_show_alt(r: GapMoveRes) -> string {
    match r {
        GapMoveRes.Good(f) => f.name + "!"
        GapMoveRes.Bad(s) => s + "!"
    }
}
@noinline
fn gap_call_move_show(cb: (GapMoveRes) -> string, r: GapMoveRes) -> string {
    cb(r)
}
fn main() {
    let on = [1].len() == 1
    let cb: (GapMoveRes) -> string = if on { gap_move_show } else { gap_move_show_alt }
    let good = GapMoveRes.Good(f: GapMoveFile(name: "a" + if on { "b" } else { "c" }))
    let bad = GapMoveRes.Bad(s: "d" + if on { "e" } else { "f" })
    print("{gap_call_move_show(cb, good)} {gap_call_move_show(cb, bad)}")
}"#
            .to_string(),
            &["owned move-only value thunk"],
        ),
        (
            "a function value wraps a borrowed plain move-only parameter",
            r#"struct BorrowFile: NoCopy {
    fd: i64
    tag: string
}
fn read_borrow_file(f: BorrowFile) -> i64 { f.fd + f.tag.len() }
fn read_borrow_file_alt(f: BorrowFile) -> i64 { f.fd + f.tag.len() + 1 }
@noinline
fn call_read(cb: (BorrowFile) -> i64, f: BorrowFile) -> i64 { cb(f) }
fn main() {
    let on = [1].len() == 1
    let cb: (BorrowFile) -> i64 = if on { read_borrow_file } else { read_borrow_file_alt }
    let f = BorrowFile(fd: 5, tag: "abc")
    print(call_read(cb, f))
}"#
            .to_string(),
            &[],
        ),
        (
            "written Display and Eq methods own a counted parameter",
            r#"struct GapOwnShow: Display, Eq {
    name: string
    fn to_string(self) -> string {
        let mut xs: [GapOwnShow] = []
        xs.push(self)
        xs[0].name
    }
    fn eq(self, other: GapOwnShow) -> bool {
        let mut xs: [GapOwnShow] = []
        xs.push(other)
        self.name == xs[0].name
    }
}
struct GapOwnWrap {
    b: GapOwnShow
}
fn main() {
    let on = [1].len() == 1
    let w1 = GapOwnWrap(b: GapOwnShow(name: "x" + if on { "y" } else { "z" }))
    let w2 = GapOwnWrap(b: GapOwnShow(name: "x" + if on { "y" } else { "z" }))
    print("{w1} {w1 == w2}")
}"#
            .to_string(),
            &["borrow adapter"],
        ),
        (
            "written Display and Eq methods borrow a counted parameter",
            r#"struct GapBorrowShow: Display, Eq {
    name: string
    fn to_string(self) -> string { self.name }
    fn eq(self, other: GapBorrowShow) -> bool { self.name == other.name }
}
struct GapBorrowWrap {
    b: GapBorrowShow
}
fn main() {
    let on = [1].len() == 1
    let w1 = GapBorrowWrap(b: GapBorrowShow(name: "x" + if on { "y" } else { "z" }))
    let w2 = GapBorrowWrap(b: GapBorrowShow(name: "x" + if on { "y" } else { "z" }))
    print("{w1} {w1 == w2}")
}"#
            .to_string(),
            &[],
        ),
        (
            "mut self dynamic call with a non-simple argument after a move-only read reaches prelude_operand",
            r#"struct GapMoveFile: NoCopy {
    name: string
}
interface GapAcc {
    fn add(mut self, f: GapMoveFile, move s: string)
}
struct GapAccVal: GapAcc {
    buf: string
    fn add(mut self, f: GapMoveFile, move s: string) { self.buf += f.name + s }
}
fn main() {
    let on = [1].len() == 1
    let f = GapMoveFile(name: "f")
    let mut acc: any GapAcc = GapAccVal(buf: "")
    acc.add(f, "a" + if on { "b" } else { "c" })
}"#
            .to_string(),
            &["prelude operand"],
        ),
        (
            "mut self dynamic call with a literal argument after a move-only read does not reach prelude_operand",
            r#"struct GapMoveFile: NoCopy {
    name: string
}
interface GapAcc {
    fn add(mut self, f: GapMoveFile, move s: string)
}
struct GapAccVal: GapAcc {
    buf: string
    fn add(mut self, f: GapMoveFile, move s: string) { self.buf += f.name + s }
}
fn main() {
    let f = GapMoveFile(name: "f")
    let mut acc: any GapAcc = GapAccVal(buf: "")
    acc.add(f, "ab")
}"#
            .to_string(),
            &[],
        ),
    ];
    for (row, source, want) in rows {
        let seen = lowered(&source);
        let mut got: Vec<&str> = LOWERING_POINTS
            .iter()
            .copied()
            .filter(|point| seen.contains(point))
            .collect();
        got.sort_unstable();
        let mut want = want.to_vec();
        want.sort_unstable();
        assert_eq!(got, want, "row `{row}`");
    }
}

/// GIVEN the programs of the seeds `0..FUZZ_SEEDS`, which the nightly reads and no others
/// WHEN the walk reads them in order
/// THEN each key of `GAP_RULES` and of `GAP_POINTS` is marked, and the walk stops once all are
#[test]
fn generated_programs_should_reach_each_gap_rule() {
    let mut walk = Walk::default();
    let missing = |walk: &Walk| -> Vec<String> {
        (GAP_RULES.iter().map(|&key| key.to_string()))
            .chain(JOIN_ORDERS.iter().map(|&(key, _)| key.to_string()))
            .chain(GAP_POINTS.iter().map(|&point| gap_key(point)))
            .filter(|key| !walk.seen.contains(key))
            .collect()
    };
    for n in 0..FUZZ_SEEDS {
        let generated = generate(&seed(n));
        walk.mut_lens = generated.mut_lens.into_iter().collect();
        walk.program(&generated.program);
        if missing(&walk).is_empty() {
            break;
        }
    }
    let missing = missing(&walk);
    assert!(
        missing.is_empty(),
        "no program of the seeds 0..{FUZZ_SEEDS} holds: {missing:#?}"
    );
}

/// The forms in which `program` holds a `unit` loop of a printed `unit` (`Gen::unit_loop`). The
/// loop follows the bound `u` as a statement, binds `u` again, or stands for an operand. A
/// printed `unit` whose tail follows the bound `u` directly has no loop.
fn unit_loop_forms(program: &str) -> FxHashSet<&'static str> {
    let mut forms = FxHashSet::default();
    let tails = [
        "[u, u] }",
        "[u, u] == [u] }",
        "[u] != [u] }",
        "Some(u) == Some(u) }",
        "u < u }",
        "u >= u }",
    ];
    for (start, _) in program.match_indices("{ let u = ") {
        let value = &program[start + "{ let u = ".len()..];
        // The `; ` after the bound value, outside the brackets of that value.
        let mut depth = 0_i32;
        let end = value.char_indices().find_map(|(i, c)| {
            match c {
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' => depth -= 1,
                ';' if depth == 0 => return Some(i),
                _ => {}
            }
            None
        });
        if let Some(rest) = end.and_then(|end| value[end..].strip_prefix("; "))
            && tails.iter().any(|tail| rest.starts_with(tail))
        {
            forms.insert("no loop");
        }
    }
    // Only a `unit` loop names its counter `v<n>` and sets it to 1: a `mut` copy names it `w<n>`.
    for (start, _) in program.match_indices("({ let mut v") {
        let counter = &program[start + "({ let mut v".len()..];
        if !counter
            .trim_start_matches(|c: char| c.is_ascii_digit())
            .starts_with(" = 1; ")
        {
            continue;
        }
        let mut depth = 0;
        let end = (program[start..].char_indices())
            .find_map(|(i, c)| {
                match c {
                    '(' => depth += 1,
                    ')' if depth == 1 => return Some(start + i + 1),
                    ')' => depth -= 1,
                    _ => {}
                }
                None
            })
            .expect("each `unit` loop should close its `(`");
        let (before, after) = (&program[..start], &program[end..]);
        let form = if before.ends_with("let u = ") {
            "binds `u` again"
        } else if before.ends_with("; ") && after.starts_with("; ") {
            "a statement"
        } else if before.ends_with('[') || before.ends_with("Some(") || after.starts_with(" < u") {
            "an operand"
        } else {
            continue;
        };
        forms.insert(form);
    }
    forms
}

/// GIVEN the programs of the seeds `0..FUZZ_SEEDS`, which the nightly reads and no others
/// WHEN the test reads the `unit` loops of their printed `unit` values, in order
/// THEN a loop is a statement in one, binds `u` again in one, and is an operand in one. One
///   printed `unit` has no loop.
#[test]
fn generated_programs_should_reach_each_form_of_a_unit_loop() {
    let all = ["a statement", "binds `u` again", "an operand", "no loop"];
    let mut seen = FxHashSet::default();
    for n in 0..FUZZ_SEEDS {
        seen.extend(unit_loop_forms(&generate(&seed(n)).program));
        if seen.len() == all.len() {
            break;
        }
    }
    let missing: Vec<_> = all.iter().filter(|form| !seen.contains(*form)).collect();
    assert!(
        missing.is_empty(),
        "no program of the seeds 0..{FUZZ_SEEDS} holds a `unit` loop as: {missing:?}"
    );
}

/// GIVEN the programs of the seeds `0..FUZZ_SEEDS`, which the nightly reads and no others
/// WHEN the build reads them in order
/// THEN each point of `LOWERING_POINTS` is marked, and the walk stops once all are
#[test]
fn generated_programs_should_reach_each_lowering_rule() {
    let mut seen: FxHashSet<&str> = FxHashSet::default();
    for n in 0..FUZZ_SEEDS {
        seen.extend(lowered(&generate(&seed(n)).program));
        if seen.len() == LOWERING_POINTS.len() {
            break;
        }
    }
    let missing: Vec<String> = (LOWERING_POINTS.iter())
        .filter(|point| !seen.contains(*point))
        .map(|point| lowering_key(point))
        .collect();
    assert!(
        missing.is_empty(),
        "no program of the seeds 0..{FUZZ_SEEDS} holds: {missing:#?}"
    );
}

/// GIVEN the programs of the seeds `0..FUZZ_SEEDS`
/// WHEN the fold of the bytes of a seed, modulo 8, is `MAIN_ARGS_GATE`
/// THEN its `program` holds `fn main(gap_args: [string])` and `print(gap_args.len())`, and no
/// other `program` does; every `plain` holds `fn main() ` and no `gap_args`; and at least one seed
/// holds the form
#[test]
fn main_should_take_args_only_in_the_gated_programs() {
    let mut gated = false;
    for n in 0..FUZZ_SEEDS {
        let data = seed(n);
        let generated = generate(&data);
        let fold = data.iter().fold(0, |fold, byte| fold ^ byte);
        let holds = fold % 8 == MAIN_ARGS_GATE;
        assert_eq!(
            generated.program.contains("fn main(gap_args: [string])"),
            holds,
            "seed {n}"
        );
        assert_eq!(
            generated.program.contains("print(gap_args.len())"),
            holds,
            "seed {n}"
        );
        assert!(
            generated.plain.contains("fn main() ")
                || generated.plain.contains("fn main() -> unit | string "),
            "seed {n}"
        );
        assert!(!generated.plain.contains("gap_args"), "seed {n}");
        gated |= holds;
    }
    assert!(gated, "no seed of 0..{FUZZ_SEEDS} is gated");
}

/// GIVEN each seed of `0..FUZZ_SEEDS`
/// WHEN `program` writes it with and without `gap_args`
/// THEN the cost and the unread bytes of `u` and `ru` are the same, so the gate makes no draw
#[test]
fn the_gate_of_main_args_should_make_no_draw() {
    for n in 0..FUZZ_SEEDS {
        let data = seed(n);
        let reversed: Vec<u8> = data.iter().rev().copied().collect();
        let [(cost, read, rewrites), gated] = [false, true].map(|main_args| {
            let mut g = Gen::new(&data);
            g.ru = Unstructured::new(&reversed);
            let (cost, _, _) = g.program(main_args);
            (cost, g.u.len(), g.ru.len())
        });
        assert_eq!((cost, read, rewrites), gated, "seed {n}");
    }
}

/// GIVEN the programs of the seeds `0..FUZZ_SEEDS`
/// WHEN a program holds `fn shapes()`
/// THEN its `program` holds `PushTally`, `twice_set(mut slots[0]`, `gap_chain(`, `GapBound`,
/// `gap_boxed(`, `GapTerm`, `GapLayered`, `GapHen`, `GapRun`, `gap_sorted(` and `gap_tail(`.
/// Its `plain` holds none of them. At least one seed holds them
#[test]
fn plain_text_should_leave_out_the_gap_forms() {
    let mut seen = false;
    for n in 0..FUZZ_SEEDS {
        let generated = generate(&seed(n));
        if !generated.program.contains("fn shapes()") {
            continue;
        }
        seen = true;
        for form in [
            "PushTally",
            "twice_set(mut slots[0]",
            "gap_chain(",
            "GapBound",
            "gap_boxed(",
            "GapTerm",
            "GapLayered",
            "GapHen",
            "GapRun",
            "gap_sorted(",
            "gap_tail(",
        ] {
            assert!(generated.program.contains(form), "seed {n}: `{form}`");
            assert!(!generated.plain.contains(form), "seed {n}: `{form}`");
        }
    }
    assert!(
        seen,
        "no program of the seeds 0..{FUZZ_SEEDS} holds `shapes`"
    );
}

/// A mutable optional array of a type with no class object gets the growth of `?.push`, when the
/// size it may reach leaves room for it within `MAX_SIZE`. No other local gets it.
#[test]
fn an_optional_array_should_get_growth_only_where_it_fits() {
    let optional = |element: Ty| Ty::Optional(Box::new(Ty::Array(Box::new(element))));
    let growth = super::stmt::GROW;
    for (row, ty, mutable, size, expected) in [
        (
            "holds nothing",
            optional(Ty::Int(IntType::I64)),
            true,
            0,
            growth,
        ),
        (
            "leaves room for the growth",
            optional(Ty::Int(IntType::I64)),
            true,
            MAX_SIZE - growth,
            growth,
        ),
        (
            "leaves one too little",
            optional(Ty::Int(IntType::I64)),
            true,
            MAX_SIZE - growth + 1,
            0,
        ),
        (
            "cannot change",
            optional(Ty::Int(IntType::I64)),
            false,
            0,
            0,
        ),
        (
            "is no optional",
            Ty::Array(Box::new(Ty::Int(IntType::I64))),
            true,
            0,
            0,
        ),
        (
            "is no array",
            Ty::Optional(Box::new(Ty::Int(IntType::I64))),
            true,
            0,
            0,
        ),
    ] {
        assert_eq!(
            Gen::optional_growth(&ty, mutable, size),
            expected,
            "row `{row}`"
        );
    }
}

/// A push through `?.` onto an optional array local runs for an array and for `None`.
#[test]
fn a_push_through_an_optional_should_take_the_place_of_its_local() {
    let mut local = false;
    for mut state in 0..64 {
        let data: Vec<u8> = (0..32)
            .flat_map(|_| splitmix64(&mut state).to_le_bytes())
            .collect();
        let mut g = with_growth(&data, 64, None);
        g.scope.vars[0].ty = Ty::Optional(Box::new(Ty::Array(Box::new(Ty::Int(IntType::I64)))));
        g.push_stmt();
        local |= g.w.out.program.starts_with("v0?.push(");
    }
    assert!(local, "no optional array push");
}

/// Only a `let mut` local gets the type `[[T]?]`, and an element of it takes `?.push`; `any_type`
/// never gives a type of three layers. One program holds both.
#[test]
fn a_mutable_array_local_should_now_and_then_hold_optional_arrays() {
    // The type is rare, and the compound parts moved the bytes: seed 64 is the first that holds
    // it now.
    let held = search_seeds(0, |n| {
        let program = generate(&seed(n)).program;
        program.contains("]?.push(")
            && program.lines().any(|line| {
                line.trim_start().starts_with("let mut ")
                    && line.split_once(": [[").is_some_and(|(_, rest)| {
                        rest.split_once(" = ")
                            .is_some_and(|(ty, _)| ty.ends_with("]?]"))
                    })
            })
    });
    assert!(
        held,
        "no program holds a `[[T]?]` local and a push onto its element"
    );
}

/// The new type stays rare. Over all seeds, a written `let mut` array type is new when it ends with
/// `]?]`. It is old when it is a `[T]` where `T` is not an array or an optional: the source of the
/// new type. The rule is one time in 8, so the new type must be fewer than a quarter of the old
/// type. The rule `!= 0` instead of `== 0` gives 13 new and 26 old, and the right rule 3 and 47.
#[test]
fn a_mutable_array_local_should_rarely_hold_optional_arrays() {
    // The ratio reads the first `SEEDS` seeds. The search for a new type reads on.
    let (mut new, mut old, mut seen_new) = (0, 0, false);
    search_seeds(SEEDS, |n| {
        for line in generate(&seed(n)).program.lines() {
            let Some(rest) = line.trim_start().strip_prefix("let mut ") else {
                continue;
            };
            let Some((_, rest)) = rest.split_once(": [") else {
                continue;
            };
            // `inner` is the written type without its first `[`.
            let Some((inner, _)) = rest.split_once(" = ") else {
                continue;
            };
            if inner.ends_with("]?]") {
                new += u64::from(n < SEEDS);
                seen_new = true;
            } else if !inner.starts_with('[') && !inner.ends_with("?]") {
                old += u64::from(n < SEEDS);
            }
        }
        seen_new
    });
    assert!(
        seen_new && new * 4 < old,
        "{new} new and {old} old array lets"
    );
}

/// A push onto an element of an array of optional arrays is written `v0[i]?.push(`, with `i`
/// below the length the array holds at least.
#[test]
fn a_push_onto_an_optional_element_should_stay_below_the_length() {
    let (mut seen, mut pushed) = ([false; 3], 0);
    for mut state in 0..1_024 {
        let data: Vec<u8> = (0..32)
            .flat_map(|_| splitmix64(&mut state).to_le_bytes())
            .collect();
        let mut g = with_growth(&data, 64, None);
        let var = &mut g.scope.vars[0];
        var.ty = Ty::Array(Box::new(Ty::Optional(Box::new(Ty::Array(Box::new(
            Ty::Int(IntType::I64),
        ))))));
        var.len = 3;
        g.ru = Unstructured::new(&data);
        let (start, grow) = (g.w.begin(), g.scope.vars[0].grow);
        g.push_stmt();
        g.w.end(start, false);
        let program = &g.w.out.program;
        for (at, seen) in seen.iter_mut().enumerate() {
            *seen |= program.contains(&format!("v0[{at}]?.push("));
        }
        assert!(!program.contains("v0[3]"), "{program}");
        if program.contains("]?.push(") {
            // The argument takes the growth of `v0`, and runs only when the element holds an array.
            assert!(g.scope.vars[0].grow < grow, "{program}");
            assert!(!g.w.out.rewritten.starts_with("let r"), "{program}");
            pushed += 1;
        }
    }
    assert_eq!(seen, [true; 3]);
    assert!(pushed > 100, "{pushed} pushes");
}

#[test]
fn an_index_of_a_local_should_stay_below_its_length() {
    // `a0` holds 3 `i64`s: `(a0[i])` reads one with `i` from 0 to 2.
    let mut seen = [false; 3];
    for mut state in 0..1_024 {
        let data: Vec<u8> = (0..8)
            .flat_map(|_| splitmix64(&mut state).to_le_bytes())
            .collect();
        let mut g = Gen::new(&data);
        let mut var = Var::new(
            "a0".to_string(),
            Ty::Array(Box::new(Ty::Int(IntType::I64))),
            false,
            0,
            0,
            0,
        );
        var.len = 3;
        g.scope.vars.push(var);
        g.expr(&Ty::Int(IntType::I64), 0);
        for read in g.w.out.program.split("(a0[").skip(1) {
            let at: usize = read
                .split_once(']')
                .and_then(|(at, _)| at.parse().ok())
                .expect("an index of `a0` should be a literal");
            assert!(at < 3, "{}", g.w.out.program);
            seen[at] = true;
        }
    }
    assert_eq!(seen, [true; 3]);
}

#[test]
fn a_type_should_nest_at_most_twice() {
    // Inputs of one repeated byte pick an array or an optional at every level they can.
    fn depth(ty: &Ty) -> u32 {
        match ty {
            Ty::Array(inner) | Ty::Optional(inner) => 1 + depth(inner),
            Ty::Int(_)
            | Ty::Float(_)
            | Ty::Bool
            | Ty::Char
            | Ty::String
            | Ty::Unit
            | Ty::Struct { .. }
            | Ty::Enum { .. } => 0,
        }
    }
    let mut deepest = 0;
    let repeated = (0..=u8::MAX).map(|byte| vec![byte; 64]);
    let mixed = (0..2_048).map(|mut state| {
        (0..2)
            .flat_map(|_| splitmix64(&mut state).to_le_bytes())
            .collect()
    });
    for data in repeated.chain(mixed) {
        let ty = Gen::new(&data).any_type();
        assert!(depth(&ty) <= 2, "{ty}");
        deepest = deepest.max(depth(&ty));
    }
    assert_eq!(deepest, 2);
}

#[test]
fn a_panicking_index_builds_its_array_within_the_cap() {
    // `([e][1])` builds `[e]` before it panics, a slot and `e`: a `string` local of 1,000 chars
    // does not fit, though one of 999 does.
    let mut panics = [0, 0];
    for (i, size) in [MAX_SIZE, MAX_SIZE - 1].into_iter().enumerate() {
        for mut state in 0..4_096 {
            let data: Vec<u8> = (0..8)
                .flat_map(|_| splitmix64(&mut state).to_le_bytes())
                .collect();
            let mut g = Gen::new(&data);
            g.scope
                .vars
                .push(Var::new("s0".to_string(), Ty::String, false, size, 0, 0));
            g.expr(&Ty::String, 0);
            panics[i] += g.w.out.program.matches("([s0][1])").count();
        }
    }
    assert_eq!(
        panics[0], 0,
        "a string of 1,000 chars should not be put in an array"
    );
    assert!(
        panics[1] > 0,
        "some input should put the string of 999 in one"
    );
}

#[test]
fn the_walker_bounds_a_while_let_only_on_a_chain_it_steps_down() {
    // `a` is a chain of 2 nodes that its `while let` steps down a node a run. Each other
    // `while let` falls short of that in one way, so the walker lists it as unbounded: no `let`
    // before it, an immutable one, a pattern that is not a variant's or binds no rest first, a
    // body that does not step to the rest, a chain of 9 nodes, and a value that is not a chain
    // of literals.
    let program = "enum E {
    A(E, i64)
    B
}

struct O {
    c: E
}

fn make() -> E {
    return E.B
}

fn mk() -> O {
    return O(c: E.B)
}

fn walk(e: E) {
    while let E.A(t, _) = e {
        print(1)
    }
}

fn main() {
    let mut a = E.A(E.A(E.B, 1), 2)
    while let E.A(t, _) = a {
        a = t
    }
    let b = E.A(E.B, 1)
    while let E.A(t, _) = b {
        print(1)
    }
    let mut n: i64? = 1
    while let v = n {
        n = None
    }
    let mut c = E.B
    while let E.B = c {
        c = E.B
    }
    let mut d = E.A(E.B, 1)
    while let E.A(E.B, _) = d {
        d = E.B
    }
    let mut f = E.A(E.B, 1)
    while let E.A(t, _) = f {
    }
    let mut g = E.A(E.B, 1)
    while let E.A(t, _) = g {
        g = E.B
    }
    let mut h = make()
    while let E.A(t, _) = h {
        h = t
    }
    let mut i = mk().c
    while let E.A(t, _) = i {
        i = t
    }
    let o = mk()
    let mut j = o.c
    while let E.A(t, _) = j {
        j = t
    }
    let mut k = E.A(make(), 1)
    while let E.A(t, _) = k {
        k = t
    }
    let mut m = E.A(E.A(E.A(E.A(E.A(E.A(E.A(E.A(E.A(E.B, 1), 1), 1), 1), 1), 1), 1), 1), 1)
    while let E.A(t, _) = m {
        m = t
    }
}
";
    let mut walk = Walk::default();
    walk.program(program);
    let chain = program.find("a {").expect("the program should walk `a`");
    assert_eq!(walk.chains.iter().copied().collect::<Vec<_>>(), [chain]);
    assert!(
        walk.seen
            .contains("reach: a `while let` walks an enum chain")
    );
    let unbounded: Vec<&str> = walk
        .unbounded
        .iter()
        .filter_map(|loop_| {
            let at: usize = loop_.strip_prefix("a `while let` at byte ")?.parse().ok()?;
            Some(&program[at..=at])
        })
        .collect();
    assert_eq!(
        unbounded,
        ["e", "b", "n", "c", "d", "f", "g", "h", "i", "j", "k", "m"],
        "{:?}",
        walk.unbounded
    );
}

/// What `declare` puts in a scope, as a program declares it.
const DECLARED: &str = "struct S0 {
    g0: string
    g1: i64
}

enum E0 {
    V0
    V1(E0, string, S0)
    V2(u8, char, bool)
    V3(string, S0)
}
";

/// `E0`, as `declare` declares it.
const E0: Ty = Ty::enumeration(0, 1);

/// `S0`, a struct of 9, and `E0`, which holds it, in each variant but the first two, and in
/// `V1` itself.
fn declare(g: &mut Gen<'_>) {
    let structure = Ty::structure(0, 9);
    let field = |name: &str, ty, cap| Field {
        name: name.to_string(),
        ty,
        cap,
    };
    let fields = vec![
        field("g0", Ty::String, 8),
        field("g1", Ty::Int(IntType::I64), 0),
    ];
    g.scope.note_struct("S0", &fields);
    g.scope.structs.push(Struct {
        fields,
        size: 9,
        applied: None,
        inferable: false,
        cycle: None,
    });
    let variant = |name: &str, fields: Vec<Ty>| Variant {
        name: name.to_string(),
        recursive: fields.iter().any(|f| matches!(f, Ty::Enum { id: 0, .. })),
        fields,
        labels: Vec::new(),
        inferable: false,
    };
    g.scope.enums.push(Enum {
        variants: vec![
            variant("V0", Vec::new()),
            variant("V1", vec![E0, Ty::String, structure.clone()]),
            variant("V2", vec![Ty::Int(IntType::U8), Ty::Char, Ty::Bool]),
            variant("V3", vec![Ty::String, structure.clone()]),
        ],
        least: 1,
        applied: None,
    });
    g.scope.types.extend([structure, E0]);
}

/// The expression `let v = ...` or `let mut v = ...` starts `text` with.
fn first_init(text: &str) -> ast::Expr {
    let source = format!("fn main() {{\n{text}\n}}\n");
    let lexed = lexer::lex(&source).expect("a generated expression should lex");
    let mut items = parser::parse(lexed, false).program.items.into_iter();
    let Some(ast::Item::Function(main)) = items.next() else {
        panic!("`main` should be the only item: {source}")
    };
    let Some(ast::StmtKind::Let { init, .. }) = main.body.stmts.into_iter().next().map(|s| s.kind)
    else {
        panic!("`main` should start with a `let`: {source}")
    };
    init
}

/// The size of a value of `K0`s, `E0`s, strings and scalars written as literals: a slot per
/// node, each string's chars, and each `K0`'s 9, which its fields may grow to; none for anything
/// else.
fn held(e: &ast::Expr) -> Option<u64> {
    let all = |es: &mut dyn Iterator<Item = &ast::Expr>| es.map(held).sum::<Option<u64>>();
    match &e.kind {
        ast::ExprKind::Int { .. }
        | ast::ExprKind::Float(_)
        | ast::ExprKind::Bool(_)
        | ast::ExprKind::Char(_)
        | ast::ExprKind::Byte(_) => Some(0),
        ast::ExprKind::ByteStr(bs) => u64::try_from(bs.len()).ok(),
        ast::ExprKind::Str(text) => u64::try_from(text.chars().count()).ok(),
        ast::ExprKind::Call { callee, .. } if callee.name.as_str() == "S0" => Some(9),
        ast::ExprKind::Field { base, .. } if name(base) == Some("E0") => Some(1),
        ast::ExprKind::MethodCall { receiver, args, .. } if name(receiver) == Some("E0") => {
            Some(1 + all(&mut args.iter().map(|arg| &arg.value))?)
        }
        _ => None,
    }
}

#[test]
fn a_variant_counts_its_node_and_fields() {
    // Nested as deep as can be, a variant's fields are literals, and it holds no `E0` itself:
    // what it holds is no more than it counts, which is no more than its most. Above that, one
    // holds `E0` itself.
    let mut measured = 0;
    let mut recursive = false;
    for max in [1, 2, 9, 10, 11, 40, 111] {
        for mut state in 0..256 {
            let data: Vec<u8> = (0..8)
                .flat_map(|_| splitmix64(&mut state).to_le_bytes())
                .collect();
            for nesting in [0, MAX_NESTING] {
                let mut g = Gen::new(&data);
                declare(&mut g);
                g.nesting = nesting;
                let size = g.variant(&E0, max, None).size;
                let text = format!("let v = {}", g.w.out.program);
                assert!(size <= max, "{size} within {max}: {text}");
                let init = first_init(&text);
                let own = matches!(&init.kind, ast::ExprKind::MethodCall { method, .. }
                    if method.name.as_str() == "V1");
                assert!(nesting < MAX_NESTING || !own, "{text}");
                recursive |= own;
                if let Some(holds) = held(&init) {
                    assert!(holds <= size, "{holds} counted as {size}: {text}");
                    measured += 1;
                }
            }
        }
    }
    assert!(
        recursive,
        "no variant above the deepest nesting should hold `E0`"
    );
    assert!(measured > 1_000, "only {measured} variants were literals");
}

#[test]
fn a_chain_counts_each_node_within_its_room() {
    // `let mut c = E0.V1(E0.V1(... end ...), s, k)`: at most `MAX_BOUND` nodes, then another
    // variant, each within a ninth of `MAX_SIZE`, so all of them within it, as `c` counts them;
    // and `c` counts no less than they hold. Nested as deep as can be, their fields are literals,
    // which show what they hold; at the top, they count the most.
    const ROOM: u64 = MAX_SIZE / (MAX_BOUND + 1);
    let mut longest = 0;
    let mut measured = 0;
    for (nesting, mut state) in [0, MAX_NESTING]
        .into_iter()
        .flat_map(|n| (0..512).map(move |s| (n, s)))
    {
        let data: Vec<u8> = (0..32)
            .flat_map(|_| splitmix64(&mut state).to_le_bytes())
            .collect();
        let mut g = Gen::new(&data);
        declare(&mut g);
        g.nesting = nesting;
        g.while_chain(0, 1);
        let text = &g.w.out.program;
        let chain = text
            .strip_prefix("let mut ")
            .and_then(|rest| rest.split_once(' '))
            .expect("a chain should start with its `let mut`")
            .0;
        let size = g
            .scope
            .vars
            .iter()
            .find(|var| var.name == chain)
            .expect("the chain should be in scope")
            .size;
        assert!(size <= MAX_SIZE, "{size}: {text}");
        let init = first_init(text);
        let (mut node, mut nodes, mut holds) = (&init, 0, Some(0));
        while let ast::ExprKind::MethodCall { method, args, .. } = &node.kind
            && method.name.as_str() == "V1"
        {
            let own = args[1..]
                .iter()
                .map(|arg| held(&arg.value))
                .sum::<Option<u64>>()
                .map(|parts| 1 + parts);
            assert!(own.is_none_or(|own| own <= ROOM), "{own:?}: {text}");
            holds = holds.zip(own).map(|(sum, own)| sum + own);
            node = &args[0].value;
            nodes += 1;
        }
        let end = held(node);
        assert!(end.is_none_or(|end| end <= ROOM), "{end:?}: {text}");
        assert!(nodes <= MAX_BOUND, "{nodes} nodes: {text}");
        assert!(
            size <= (nodes + 1) * ROOM,
            "{size} for {nodes} nodes: {text}"
        );
        longest = longest.max(nodes);
        if let Some(holds) = holds.zip(end).map(|(sum, end)| sum + end) {
            assert!(holds <= size, "{holds} counted as {size}: {text}");
            measured += 1;
        }
    }
    assert_eq!(
        longest, MAX_BOUND,
        "no chain should fail to reach {MAX_BOUND} nodes"
    );
    assert!(measured > 300, "only {measured} chains were literals");
}

#[test]
fn chain_should_end_in_a_variant_within_its_room() {
    // `E0.V2(K0())` holds 112, past the ninth of `MAX_SIZE` each node of a chain has, so a
    // chain of `E0.V1` ends in `E0.V0`.
    for mut state in 0..64 {
        let data: Vec<u8> = (0..32)
            .flat_map(|_| splitmix64(&mut state).to_le_bytes())
            .collect();
        let mut g = Gen::new(&data);
        let structure = Ty::structure(0, 111);
        g.scope.structs.push(Struct {
            fields: Vec::new(),
            size: 111,
            applied: None,
            inferable: false,
            cycle: None,
        });
        let variant = |name: &str, fields: Vec<Ty>| Variant {
            name: name.to_string(),
            recursive: fields.iter().any(|f| matches!(f, Ty::Enum { id: 0, .. })),
            fields,
            labels: Vec::new(),
            inferable: false,
        };
        g.scope.enums.push(Enum {
            variants: vec![
                variant("V0", Vec::new()),
                variant("V1", vec![E0, Ty::Int(IntType::I64)]),
                variant("V2", vec![structure.clone()]),
            ],
            least: 1,
            applied: None,
        });
        g.scope.types.extend([structure, E0]);
        g.while_chain(0, 1);
        let text = &g.w.out.program;
        let init = first_init(text);
        let mut node = &init;
        while let ast::ExprKind::MethodCall { method, args, .. } = &node.kind
            && method.name.as_str() == "V1"
        {
            node = &args[0].value;
        }
        let ast::ExprKind::Field { name, .. } = &node.kind else {
            panic!("the chain should end in `E0.V0`: {text}")
        };
        assert_eq!(name.name.as_str(), "V0", "{text}");
    }
}

#[test]
fn every_match_checks_without_an_unreachable_arm() {
    // Matches of each tested type, `E0` among them, with guards, alternatives and nested
    // patterns.
    let program = matches_check_clean(DECLARED, declare);
    // And each kind of pattern comes: a letter, a negative number, an inclusive range, a lone
    // `bool`, a word alone and with another, a variant named with its enum, and a variant
    // within a variant within a variant, but no deeper; and a guard.
    let arms: Vec<&str> = program
        .lines()
        .filter(|line| line.contains(" => "))
        .collect();
    assert!(
        arms.iter().any(|arm| arm.contains(" if ")),
        "no arm has a guard"
    );
    let patterns: Vec<&str> = arms
        .iter()
        .filter_map(|arm| arm.trim().split(" => ").next()?.split(" if ").next())
        .collect();
    let kinds: [(&str, Is); 10] = [
        ("a letter", |p| p.contains('\'')),
        ("a lone number", |p| p.parse::<i64>().is_ok()),
        ("a negative number", |p| p.starts_with('-')),
        ("an inclusive range", |p| p.contains("..=")),
        ("a lone `bool`", |p| p == "true" || p == "false"),
        ("a lone word", |p| p.starts_with('"') && !p.contains(" | ")),
        ("two words", |p| p.starts_with('"') && p.contains(" | ")),
        ("a qualified variant", |p| p.starts_with("E0.V")),
        ("a nested variant", |p| {
            p.contains("(V") || p.contains("(E0.V")
        }),
        ("a variant three deep", |p| depth(p) == 3),
    ];
    for (kind, is) in kinds {
        assert!(patterns.iter().any(|p| is(p)), "no pattern is {kind}");
    }
    let deepest = patterns.iter().map(|p| depth(p)).max();
    assert_eq!(deepest, Some(3), "a variant pattern nests too deep");
}

/// `main` of 4096 matches after `header`, whose types `declare` gives the generator, asserted
/// to check clean: no arm overlaps one above it, and `_` or a name comes only where the arms
/// leave a value unmatched (W0006 otherwise, and E0130 where it does not come but should).
fn matches_check_clean(header: &str, declare: fn(&mut Gen<'_>)) -> String {
    let mut program = format!("{header}\nfn main() {{\n");
    for mut state in 0..4_096 {
        let data: Vec<u8> = (0..8)
            .flat_map(|_| splitmix64(&mut state).to_le_bytes())
            .collect();
        let mut g = Gen::new(&data);
        declare(&mut g);
        // Literals leave the input to the arms.
        g.nesting = MAX_NESTING;
        g.blocks = 1;
        g.match_expr(&Ty::Int(IntType::I64), 0, false);
        // Its arms are a block, which it leaves.
        assert_eq!(g.blocks, 1);
        writeln!(program, "    let _ = {}", g.w.out.program)
            .expect("writing to a `String` should succeed");
    }
    program.push_str("}\n");
    let (_, diagnostics) = front_end(&program);
    let wrong: Vec<String> = diagnostics
        .iter()
        .filter(|d| d.severity() == Severity::Error || d.code().as_str() == "W0006")
        .map(|d| {
            let line = program[..d.span().start()].matches('\n').count();
            let text = program.lines().nth(line).unwrap_or_default();
            format!("{} at line {}: {text}", d.code().as_str(), line + 1)
        })
        .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
    program
}

#[test]
fn enum_match_should_end_in_a_catch_all_only_where_arms_leave_a_value() {
    // Of an enum small enough that its arms often cover it, alone or two together, with or
    // without a guard: some matches end in a variant's arm and others in `_` or a name.
    const SMALL: &str = "enum E0 {\n    V0\n    V1(bool)\n    V2\n}\n";
    let program = matches_check_clean(SMALL, |g| {
        let variant = |name: &str, fields: Vec<Ty>| Variant {
            name: name.to_string(),
            recursive: fields.iter().any(|f| matches!(f, Ty::Enum { id: 0, .. })),
            fields,
            labels: Vec::new(),
            inferable: false,
        };
        g.scope.enums.push(Enum {
            variants: vec![
                variant("V0", Vec::new()),
                variant("V1", vec![Ty::Bool]),
                variant("V2", Vec::new()),
            ],
            least: 1,
            applied: None,
        });
        g.scope.types.push(E0);
    });
    let variant = |p: &str| p.starts_with('V') || p.starts_with("E0.");
    let (mut covered, mut open) = (0, 0);
    for one in program.split("let _ = (match ").skip(1) {
        let patterns: Vec<&str> = one
            .lines()
            .filter_map(|line| Some(line.trim().split_once(" => ")?.0))
            .collect();
        if patterns.first().is_some_and(|p| variant(p)) {
            if patterns.last().is_some_and(|p| variant(p)) {
                covered += 1;
            } else {
                open += 1;
            }
        }
    }
    assert!(covered > 0 && open > 0, "{covered} covered, {open} open");
}

/// Whether a pattern's text is of some kind.
type Is = fn(&str) -> bool;

/// How deep the variants of `pattern` nest: its parentheses, but those of a `Some`, which is
/// a layer of an optional.
fn depth(pattern: &str) -> usize {
    // Whether each open parenthesis is a variant's.
    let mut open: Vec<bool> = Vec::new();
    let mut deepest = 0;
    for (at, c) in pattern.char_indices() {
        match c {
            '(' => {
                open.push(!pattern[..at].ends_with("Some"));
                deepest = deepest.max(open.iter().filter(|&&variant| variant).count());
            }
            ')' => {
                open.pop();
            }
            _ => {}
        }
    }
    deepest
}

#[test]
fn declared_type_should_leave_arrays_among_the_types() {
    // With `S0` and `E0` declared, they share one choice with the values, and arrays still
    // come, of them as well.
    let (mut arrays, mut of_declared) = (0, 0);
    for mut state in 0..1_024 {
        let data: Vec<u8> = splitmix64(&mut state).to_le_bytes().to_vec();
        let mut g = Gen::new(&data);
        declare(&mut g);
        if let Ty::Array(element) = g.any_type() {
            arrays += 1;
            of_declared += usize::from(matches!(*element, Ty::Struct { .. } | Ty::Enum { .. }));
        }
    }
    assert!(arrays > 0, "no array with `S0` and `E0` declared");
    assert!(of_declared > 0, "no array of `S0` or `E0`");
}

#[test]
fn a_variant_should_be_recursive_when_it_holds_its_enum() {
    let (mut recursive, mut other) = (0, 0);
    search_seeds(SEEDS, |n| {
        let data = seed(n);
        let mut g = Gen::new(&data);
        g.program(false);
        for (id, e) in g.scope.enums.iter().enumerate() {
            let own = |ty: &Ty| matches!(ty, Ty::Enum { id: own, .. } if *own == id);
            for variant in &e.variants {
                // An instance of a generic enum says it by its declaration, not by its fields.
                if e.applied.is_none() {
                    assert_eq!(variant.recursive, variant.fields.iter().any(own));
                }
                recursive += usize::from(variant.recursive);
                other += usize::from(!variant.recursive);
            }
        }
        recursive > 0 && other > 0
    });
    assert!(
        recursive > 0 && other > 0,
        "{recursive} recursive, {other} not"
    );
}

#[test]
fn each_count_should_reach_its_most_and_stay_within_it() {
    // 3 fields of a class or a variant, 2 methods, 2 to 4 variants.
    let (mut fields, mut methods, mut variants, mut payload) = (0, 0, (usize::MAX, 0), 0);
    for mut state in 0..1_024 {
        let data: Vec<u8> = (0..8)
            .flat_map(|_| splitmix64(&mut state).to_le_bytes())
            .collect();
        let mut g = Gen::new(&data);
        g.class();
        // The class alone: an enum has one method of its own.
        let class = g.w.out.program.clone();
        g.enumeration();
        fields = fields.max(g.scope.structs[0].fields.len());
        methods = methods.max(class.lines().filter(|l| l.starts_with("    fn ")).count());
        let count = g.scope.enums[0].variants.len();
        variants = (variants.0.min(count), variants.1.max(count));
        let most = g.scope.enums[0]
            .variants
            .iter()
            .map(|v| v.fields.len())
            .max();
        payload = payload.max(most.unwrap_or(0));
    }
    assert_eq!((fields, methods, variants, payload), (3, 2, (2, 4), 3));
}

#[test]
fn cap_should_hold_the_least_value_of_its_field() {
    // A `K0` of 50, or a `K0` optional, takes its 50 and more; a number, or a number optional,
    // takes none.
    let structure = Ty::structure(0, 50);
    for byte in 0..3 {
        let data = [byte];
        let mut g = Gen::new(&data);
        assert_eq!(g.size_for(&structure, &[0, 8, 32]), 50);
        let mut g = Gen::new(&data);
        assert!(g.size_for(&Ty::Optional(Box::new(structure.clone())), &[0, 8, 32]) >= 50);
        let mut g = Gen::new(&data);
        assert_eq!(g.size_for(&Ty::Int(IntType::I64), &[0, 8, 32]), 0);
        let mut g = Gen::new(&data);
        assert_eq!(
            g.size_for(&Ty::Optional(Box::new(Ty::Int(IntType::I64))), &[0, 8, 32]),
            0
        );
    }
}

#[test]
fn part_should_hold_at_most_its_whole_or_a_struct_its_own() {
    assert_eq!(Ty::String.within(40), 40);
    assert_eq!(Ty::Optional(Box::new(Ty::String)).within(40), 40);
    assert_eq!(Ty::structure(0, 9).within(40), 9);
}

#[test]
fn field_type_past_most_should_be_an_i64() {
    for (size, fits) in [(50, true), (51, false)] {
        let mut g = Gen::new(&[6]);
        let structure = Ty::structure(0, 50);
        g.scope.types.push(structure.clone());
        let ty = g.field_type(size);
        assert_eq!(
            ty,
            if fits {
                structure
            } else {
                Ty::Int(IntType::I64)
            },
            "within {size}"
        );
    }
}

#[test]
fn generated_k_struct_printed_bound_should_cover_its_fields() {
    // GIVEN a generated `S0` struct declaration with one `string` field
    let mut g = Gen::new(&[1, 5, 2]);
    g.class();
    let ty = g
        .scope
        .types
        .last()
        .expect("g.class() should push its struct type")
        .clone();
    // WHEN we compute its flat printed bound
    let bound = ty.printed(1 + 32, None, g.scope.nodes);
    let min_printed = "S0(g1: \"\")".chars().count() as u64;
    // THEN the bound covers the struct name, field label, parens, and quotes
    assert!(
        bound >= min_printed,
        "bound {bound} < {min_printed} for `{}`",
        g.w.out.program
    );
}

#[test]
fn a_field_cap_past_most_should_be_an_i64() {
    for (held, fits) in [(67, true), (68, false)] {
        let mut g = Gen::new(&[2, 6, 5, 2]);
        g.scope.structs.push(Struct {
            fields: Vec::new(),
            size: held,
            applied: None,
            inferable: false,
            cycle: None,
        });
        g.scope.types.push(Ty::structure(0, held));
        g.class();
        let structure = &g.scope.structs[1];
        let last = &structure.fields[1];
        let (ty, cap) = if fits {
            (Ty::String, 32)
        } else {
            (Ty::Int(IntType::I64), 0)
        };
        assert_eq!((&last.ty, last.cap), (&ty, cap), "{}", g.w.out.program);
        assert_eq!(structure.size, 1 + held + cap, "{}", g.w.out.program);
    }
}

/// Checks seed `n`'s declared types as `declared_types_keep_their_sizes` says.
fn check_declared_types(n: u64) {
    let data = seed(n);
    let mut g = Gen::new(&data);
    g.program(false);
    let text = &g.w.out.program;
    for structure in &g.scope.structs {
        let caps: u64 = structure.fields.iter().map(|field| field.cap).sum();
        assert_eq!(structure.size, 1 + caps, "{text}");
        assert!(structure.size <= MOST, "{text}");
        for field in &structure.fields {
            let least = match &field.ty {
                Ty::Optional(payload) => payload.floor(),
                ty => ty.floor(),
            };
            assert!(field.cap >= least, "{}: {text}", field.name);
        }
    }
    for (id, e) in g.scope.enums.iter().enumerate() {
        let own = |ty: &Ty| matches!(ty, Ty::Enum { id: of, .. } if *of == id);
        let first = &e.variants[0].fields;
        assert!(!first.iter().any(own), "{text}");
        assert_eq!(
            e.least,
            1 + first.iter().map(Ty::floor).sum::<u64>(),
            "{text}"
        );
    }
}

fn declared_types_keep_their_sizes(seeds: std::ops::Range<u64>) {
    for n in seeds {
        check_declared_types(n);
    }
}

// Two batches of 256 seeds, so nextest runs them in parallel within the time budget.
#[test]
fn declared_types_keep_their_sizes_0() {
    declared_types_keep_their_sizes(0..256);
}

#[test]
fn declared_types_keep_their_sizes_256() {
    declared_types_keep_their_sizes(256..512);
}

#[test]
fn mutable_array_of_large_elements_should_hold_fewer_of_them() {
    let mut fewer = 0;
    for mut state in 0..1_024 {
        let data: Vec<u8> = (0..8)
            .flat_map(|_| splitmix64(&mut state).to_le_bytes())
            .collect();
        let mut g = Gen::new(&data);
        let structure = Ty::structure(0, 99);
        g.scope.structs.push(Struct {
            fields: vec![Field {
                name: "g0".to_string(),
                ty: Ty::String,
                cap: 98,
            }],
            size: 99,
            applied: None,
            inferable: false,
            cycle: None,
        });
        let variant = |name: &str, fields: Vec<Ty>| Variant {
            name: name.to_string(),
            recursive: fields.iter().any(|f| matches!(f, Ty::Enum { id: 0, .. })),
            fields,
            labels: Vec::new(),
            inferable: false,
        };
        g.scope.enums.push(Enum {
            variants: vec![
                variant("V0", vec![structure.clone()]),
                variant("V1", Vec::new()),
            ],
            least: 100,
            applied: None,
        });
        let element = Ty::enumeration(0, 100);
        g.scope.types.extend([structure, element.clone()]);
        g.array_let(
            "v0".to_string(),
            Ty::Array(Box::new(element.clone())),
            &element,
        );
        let var = &g.scope.vars[0];
        assert!(
            var.len + var.len * var.base <= var.size && var.size <= MAX_SIZE,
            "{}",
            g.w.out.program
        );
        fewer += usize::from(var.len > 0 && (var.len + 1) * (1 + var.base) > MAX_SIZE);
    }
    assert!(
        fewer > 0,
        "no array should fail to fill all the elements that fit"
    );
}

#[test]
fn every_rewritten_copy_checks_clean() {
    for data in seeds() {
        checked(&generate(&data).rewritten);
    }
}

#[test]
fn a_message_should_not_break_a_line() {
    // A panic's record is the last stderr line, which `judge_pair` reads as one line.
    let mut messages = Vec::new();
    search_seeds(SEEDS, |n| {
        // The rewritten copy writes the same messages.
        let source = generate(&seed(n)).program;
        let (ast, _) = checked(&source);
        let mut walk = Walk {
            source,
            ..Walk::default()
        };
        walk.ast(&ast);
        messages.extend(walk.messages);
        !messages.is_empty()
    });
    assert!(!messages.is_empty(), "no seed writes a message");
    let broken: Vec<&String> = messages
        .iter()
        .filter(|m| m.contains(['\n', '\r']))
        .collect();
    assert!(broken.is_empty(), "messages that break a line: {broken:?}");
}

#[test]
fn every_rewrite_should_be_made_by_some_seed() {
    let mut made = FxHashMap::default();
    let rewrites: [&str; 6] = ["Block", "DeadIf", "Swap", "Let", "Const", "MutCopy"];
    search_seeds(SEEDS, |n| {
        for rewrite in generate(&seed(n)).made {
            *made.entry(format!("{rewrite:?}")).or_insert(0) += 1;
        }
        rewrites.iter().all(|rewrite| made.contains_key(*rewrite))
    });
    let missing: Vec<&str> = rewrites
        .into_iter()
        .filter(|rewrite| !made.contains_key(*rewrite))
        .collect();
    assert!(missing.is_empty(), "no seed's copy holds: {missing:?}");
}

/// Whether `name` is a local the Let rewrite declares: `r` and a number.
fn bound(name: Option<&str>) -> bool {
    name.and_then(|name| name.strip_prefix('r'))
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// Cached set of non-panicking, effect-free prelude method names derived from `PRELUDE_SOURCE`.
static PURE_PRELUDE_NAMES: OnceLock<FxHashSet<String>> = OnceLock::new();

struct PurityEnv<'a> {
    target: &'a str,
    float_array: bool,
    pure: &'a FxHashSet<String>,
    returns_target: &'a FxHashSet<String>,
}

fn is_float_type(ty: &ast::TypeExpr) -> bool {
    ty.optional == 0
        && matches!(&ty.kind, ast::TypeKind::Name(n) if matches!(n.as_str(), "f32" | "f64"))
}

fn is_float_array(ty: &ast::TypeExpr) -> bool {
    ty.optional == 0 && matches!(&ty.kind, ast::TypeKind::Array(elem) if is_float_type(elem))
}

fn is_float_operand(e: &ast::Expr, locals: &FxHashMap<Symbol, bool>) -> bool {
    match &e.kind {
        ast::ExprKind::Float(_) => true,
        ast::ExprKind::Name(name) => locals.get(name).copied().unwrap_or(false),
        _ => false,
    }
}

fn is_float_arith(op: ast::BinaryOp) -> bool {
    matches!(
        op,
        ast::BinaryOp::Add
            | ast::BinaryOp::Sub
            | ast::BinaryOp::Mul
            | ast::BinaryOp::Div
            | ast::BinaryOp::Rem
    )
}

fn pure_same_target_chain(
    expr: &ast::Expr,
    env: &PurityEnv<'_>,
    locals: &FxHashMap<Symbol, bool>,
) -> bool {
    match &expr.kind {
        ast::ExprKind::SelfValue => true,
        ast::ExprKind::MethodCall {
            receiver,
            method,
            types,
            args,
            safe: false,
            ..
        } if types.is_empty() => {
            let key = format!("{}.{}", env.target, method.name);
            env.pure.contains(&key)
                && env.returns_target.contains(&key)
                && pure_same_target_chain(receiver, env, locals)
                && args
                    .iter()
                    .all(|arg| arg.mut_keyword.is_none() && pure_expr(&arg.value, env, locals))
        }
        _ => false,
    }
}

fn pure_expr(expr: &ast::Expr, env: &PurityEnv<'_>, locals: &FxHashMap<Symbol, bool>) -> bool {
    match &expr.kind {
        ast::ExprKind::Int { .. }
        | ast::ExprKind::Float(_)
        | ast::ExprKind::Bool(_)
        | ast::ExprKind::Char(_)
        | ast::ExprKind::Byte(_)
        | ast::ExprKind::ByteStr(_)
        | ast::ExprKind::Str(_)
        | ast::ExprKind::NoneLit
        | ast::ExprKind::SelfValue
        | ast::ExprKind::Name(_) => true,
        ast::ExprKind::Block(block) => pure_block(block, env, locals),
        ast::ExprKind::DotVariant { args, .. } => args
            .as_ref()
            .is_none_or(|(args, _)| args.iter().all(|a| pure_expr(&a.value, env, locals))),
        ast::ExprKind::If {
            clauses,
            then_block,
            else_block,
        } => {
            clauses.iter().all(|c| match c {
                ast::CondClause::Cond(expr) => pure_expr(expr, env, locals),
                ast::CondClause::Let { .. } => false,
            }) && pure_block(then_block, env, locals)
                && else_block
                    .as_ref()
                    .is_none_or(|block| pure_block(block, env, locals))
        }
        ast::ExprKind::Compare { operands, .. } => operands
            .iter()
            .all(|operand| pure_expr(operand, env, locals)),
        ast::ExprKind::Binary { op, lhs, rhs, .. } => {
            is_float_arith(*op) && is_float_operand(lhs, locals) && is_float_operand(rhs, locals)
        }
        ast::ExprKind::MethodCall {
            receiver,
            method,
            types,
            args,
            safe: false,
            ..
        } if types.is_empty() => {
            let key = format!("{}.{}", env.target, method.name);
            env.pure.contains(&key)
                && pure_same_target_chain(receiver, env, locals)
                && args
                    .iter()
                    .all(|arg| arg.mut_keyword.is_none() && pure_expr(&arg.value, env, locals))
        }
        _ => false,
    }
}

fn pure_block(block: &ast::Block, env: &PurityEnv<'_>, outer: &FxHashMap<Symbol, bool>) -> bool {
    let mut locals = outer.clone();
    for stmt in &block.stmts {
        let ok = match &stmt.kind {
            ast::StmtKind::Let { name, ty, init, .. } => {
                let ok = pure_expr(init, env, &locals);
                let is_float = ty.as_ref().is_none_or(is_float_type)
                    && matches!(init.kind, ast::ExprKind::Float(_));
                locals.insert(name.name, is_float);
                ok
            }
            ast::StmtKind::For {
                name,
                source: ast::ForSource::Array(src),
                body,
                ..
            } => {
                if !pure_expr(src, env, &locals) {
                    return false;
                }
                let mut inner = locals.clone();
                let elem_is_float = env.float_array && matches!(src.kind, ast::ExprKind::SelfValue);
                inner.insert(name.name, elem_is_float);
                pure_block(body, env, &inner)
            }
            ast::StmtKind::Assign { target, value } => {
                matches!(&target.kind, ast::ExprKind::Name(n) if locals.contains_key(n))
                    && pure_expr(value, env, &locals)
            }
            ast::StmtKind::CompoundAssign {
                op, target, value, ..
            } => {
                is_float_arith(*op)
                    && matches!(&target.kind, ast::ExprKind::Name(n) if locals.contains_key(n))
                    && is_float_operand(target, &locals)
                    && is_float_operand(value, &locals)
            }
            ast::StmtKind::Expr(expr) => pure_expr(expr, env, &locals),
            _ => false,
        };
        if !ok {
            return false;
        }
    }
    true
}

/// Derives non-panicking, effect-free method names (`target.method`) from `extend` blocks.
fn pure_prelude_names(items: &[ast::Item]) -> FxHashSet<String> {
    let mut candidates = Vec::new();
    let mut returns_target = FxHashSet::default();
    for item in items {
        let ast::Item::Extend(extend) = item else {
            continue;
        };
        let target_name = match &extend.target.kind {
            ast::TypeKind::Name(name) => Some(name.as_str()),
            ast::TypeKind::Applied(applied) => Some(applied.name.as_str()),
            _ => None,
        };
        if !extend.type_params.is_empty()
            || extend.interface.is_some()
            || target_name == Some("Iterable")
        {
            continue;
        }
        let target = extend.target.to_string();
        let float_array = is_float_array(&extend.target);
        for method in &extend.methods {
            if method.type_params.is_empty()
                && method.self_param.is_some()
                && method.mut_self.is_none()
                && method.params.iter().all(|p| !p.mode.is_mut())
            {
                let key = format!("{target}.{}", method.name.name);
                if method
                    .ret
                    .as_ref()
                    .is_some_and(|ret| ret.to_string() == target)
                {
                    returns_target.insert(key.clone());
                }
                candidates.push((target.clone(), float_array, key, method));
            }
        }
    }
    let mut pure = FxHashSet::default();
    loop {
        let mut changed = false;
        for (target, float_array, key, method) in &candidates {
            if pure.contains(key) {
                continue;
            }
            let locals: FxHashMap<Symbol, bool> = method
                .params
                .iter()
                .map(|p| (p.name.name, is_float_type(&p.ty)))
                .collect();
            let env = PurityEnv {
                target,
                float_array: *float_array,
                pure: &pure,
                returns_target: &returns_target,
            };
            if pure_block(&method.body, &env, &locals) {
                pure.insert(key.clone());
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    pure
}

/// For each function of `program`: whether a call of it is pure, if its arguments are.
fn pure_calls(program: &tir::Program) -> Vec<bool> {
    let pure = PURE_PRELUDE_NAMES
        .get_or_init(|| pure_prelude_names(&prelude_program(PRELUDE_SOURCE).program.items));
    (program.functions.iter().enumerate())
        .map(|(at, f)| at >= program.prelude.funcs && pure.contains(f.name.as_str()))
        .collect()
}

#[test]
fn pure_prelude_names_should_derive_only_non_panicking_prelude_methods() {
    // GIVEN the real prelude source
    let real = pure_prelude_names(&prelude_program(PRELUDE_SOURCE).program.items);
    let expected_real: FxHashSet<String> = [
        "i8.min",
        "i8.max",
        "i8.clamp",
        "i16.min",
        "i16.max",
        "i16.clamp",
        "i32.min",
        "i32.max",
        "i32.clamp",
        "i64.min",
        "i64.max",
        "i64.clamp",
        "u8.min",
        "u8.max",
        "u8.clamp",
        "u16.min",
        "u16.max",
        "u16.clamp",
        "u32.min",
        "u32.max",
        "u32.clamp",
        "u64.min",
        "u64.max",
        "u64.clamp",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    // THEN only the non-panicking prelude methods are pure
    assert_eq!(real, expected_real);

    // GIVEN synthetic extend blocks covering float sums, integer ops, generics, and bad calls
    let synthetic = "\
extend i64 { fn abs(self) -> i64 { if self < 0 { -self } else { self } } }
extend [f32] { fn sum(self) -> f32 { let mut t = 0.0; for x in self { t += x }; t } }
extend [f64] { fn bad(self, n: i64) -> i64 { n + 1 } }
extend<T> [T] { fn same(self) -> [T] { self } }
extend [f32] { fn bad2(self, xs: [i64]) -> i64 { xs.sum() } }
extend [f32] {
    fn ints(self, xs: [i64]) -> [i64] { xs }
    fn bad_chain(self, xs: [i64]) -> i64 { self.ints(xs).sum() }
}
extend Iterable { fn zero(self) -> i64 { 0 } }
extend Iterable { fn drain(self) -> i64 { 0 } }
extend Iterable<Item = f64> { fn sum(self) -> f64 { let mut t = 0.0; for x in self { t += x }; t } }
";
    // WHEN pure_prelude_names inspects the synthetic AST
    let got = pure_prelude_names(&prelude_program(synthetic).program.items);
    // THEN only [f32].sum is accepted
    assert!(got.contains("[f32].sum"), "expected [f32].sum in {got:?}");
    for excluded in [
        "i64.abs",
        "[f64].bad",
        "[T].same",
        "[f32].bad2",
        "[f32].bad_chain",
        "Iterable.zero",
        "Iterable.drain",
        "Iterable<Item = f64>.sum",
    ] {
        assert!(!got.contains(excluded), "unexpected {excluded} in {got:?}");
    }
}

/// The `let r<n>` statements of a function of a rewritten copy, each checked against the Let
/// rewrite's condition (decision 2) from the typed tree alone.
struct Lets<'f> {
    locals: &'f [tir::Local],
    /// For each function of the typed tree: whether a call of it has no effect and cannot panic
    /// (see `pure_prelude_names`).
    pure_calls: &'f [bool],
    /// The values of the `r<n>` whose value is a known integer.
    values: FxHashMap<usize, i128>,
    /// While the use of an `r<n>` is sought: the local.
    sought: Option<tir::LocalId>,
    /// Where it was found: under a condition, after an effect.
    found: Option<(bool, bool)>,
    /// How many conditions the walk is under, and whether an effect ran before this point.
    conditional: usize,
    effect: bool,
    /// How many `let`s were checked, and what broke the condition.
    checked: usize,
    broken: Vec<String>,
}

impl<'f> Lets<'f> {
    fn new(locals: &'f [tir::Local], pure_calls: &'f [bool]) -> Self {
        Lets {
            locals,
            pure_calls,
            values: FxHashMap::default(),
            sought: None,
            found: None,
            conditional: 0,
            effect: false,
            checked: 0,
            broken: Vec::new(),
        }
    }

    fn name(&self, local: tir::LocalId) -> Option<&str> {
        self.locals[local.0].name.as_deref()
    }

    fn block(&mut self, block: &tir::Block) {
        for (i, stmt) in block.stmts.iter().enumerate() {
            if self.sought.is_none() {
                self.check(&block.stmts[i..], block.value.as_deref());
            }
            self.stmt(stmt);
        }
        if let Some(value) = &block.value {
            self.expr(value);
        }
    }

    /// Checks the `let` that starts `stmts`, if the Let rewrite wrote it: its value is pure,
    /// and its statement, which the other such `let`s after it may hold, uses it first where it
    /// runs unconditionally and after no effect. A block's last statement is its `value`.
    fn check(&mut self, stmts: &[tir::Stmt], value: Option<&tir::Expr>) {
        let [tir::Stmt::Let { local, init }, rest @ ..] = stmts else {
            return;
        };
        if !bound(self.name(*local)) {
            return;
        }
        self.checked += 1;
        let name = self.name(*local).unwrap_or_default().to_string();
        if !self.pure(init, false) {
            self.broken.push(format!("`{name}` holds what is not pure"));
        }
        if let Some(value) = self.value(init) {
            self.values.insert(local.0, value);
        }
        let outer = (self.conditional, self.effect);
        self.sought = Some(*local);
        for host in rest {
            (self.conditional, self.effect) = (0, false);
            self.stmt(host);
            let next = matches!(host, tir::Stmt::Let { local, .. } if bound(self.name(*local)));
            if self.found.is_some() || !next {
                break;
            }
        }
        if let Some(value) = value
            && self.found.is_none()
            && rest.iter().all(
                |stmt| matches!(stmt, tir::Stmt::Let { local, .. } if bound(self.name(*local))),
            )
        {
            (self.conditional, self.effect) = (0, false);
            self.expr(value);
        }
        match self.found.take() {
            None => self
                .broken
                .push(format!("`{name}`'s statement does not use it")),
            Some((true, _)) => self
                .broken
                .push(format!("`{name}` is used under a condition")),
            Some((false, true)) => self
                .broken
                .push(format!("`{name}` is used after an effect")),
            Some((false, false)) => {}
        }
        self.sought = None;
        (self.conditional, self.effect) = outer;
    }

    fn stmt(&mut self, stmt: &tir::Stmt) {
        match stmt {
            tir::Stmt::Let { init, .. } | tir::Stmt::Expr(init) => self.expr(init),
            tir::Stmt::Assign { place, value, .. }
            | tir::Stmt::Append { place, value, .. }
            | tir::Stmt::Push { place, value, .. }
            | tir::Stmt::Compound { place, value, .. } => {
                self.place(place);
                // Through `?.`, the value runs only when the optional holds one.
                if Self::place_has_some(place) {
                    self.conditionally(|walk| walk.expr(value));
                } else {
                    self.expr(value);
                }
            }
            tir::Stmt::LetElse {
                scrutinee,
                else_block,
                ..
            } => {
                self.expr(scrutinee);
                self.conditionally(|walk| walk.block(else_block));
            }
            tir::Stmt::ForArray { iterable, body, .. }
            | tir::Stmt::ForIter { iterable, body, .. } => {
                self.expr(iterable);
                self.conditionally(|walk| walk.block(body));
            }
        }
    }

    fn place(&mut self, place: &tir::Place) {
        match place {
            tir::Place::Local(_) => {}
            tir::Place::Index { base, index } => {
                self.place(base);
                self.expr(index);
            }
            tir::Place::Some(base) | tir::Place::StructField { base, .. } => self.place(base),
        }
    }

    fn conditionally(&mut self, walk: impl FnOnce(&mut Self)) {
        self.conditional += 1;
        walk(self);
        self.conditional -= 1;
    }

    fn place_has_some(mut place: &tir::Place) -> bool {
        loop {
            match place {
                tir::Place::Some(_) => return true,
                tir::Place::Index { base, .. } | tir::Place::StructField { base, .. } => {
                    place = base;
                }
                tir::Place::Local(_) => return false,
            }
        }
    }

    /// Walks `e` in the order it runs.
    #[expect(
        clippy::too_many_lines,
        reason = "one arm per kind of expression, with no `_` arm to miss a new one"
    )]
    fn expr(&mut self, e: &tir::Expr) {
        match &e.kind {
            tir::ExprKind::Int(_)
            | tir::ExprKind::Float(_)
            | tir::ExprKind::Bool(_)
            | tir::ExprKind::Char(_)
            | tir::ExprKind::Str(_)
            | tir::ExprKind::ByteStr(_)
            | tir::ExprKind::None
            | tir::ExprKind::Unit
            | tir::ExprKind::ReadLine
            | tir::ExprKind::MainFailed { .. }
            | tir::ExprKind::TypeName(_)
            | tir::ExprKind::Break { value: None, .. }
            | tir::ExprKind::Continue { .. }
            | tir::ExprKind::FuncRef { .. } => {}
            tir::ExprKind::Closure { captures, .. } => {
                for cap in captures {
                    if self.sought == Some(cap.local) && self.found.is_none() {
                        self.found = Some((self.conditional > 0, self.effect));
                    }
                }
            }
            tir::ExprKind::Local(local) => {
                if self.sought == Some(*local) && self.found.is_none() {
                    self.found = Some((self.conditional > 0, self.effect));
                }
            }
            tir::ExprKind::CallValue { callee, args, .. } => {
                self.expr(callee);
                for arg in args {
                    self.expr(arg);
                }
            }
            tir::ExprKind::Call { args, .. }
            | tir::ExprKind::InterfaceCall { args, .. }
            | tir::ExprKind::DynCall { args, .. }
            | tir::ExprKind::Struct { args, .. }
            | tir::ExprKind::Variant { args, .. }
            | tir::ExprKind::ArrayLit(args)
            | tir::ExprKind::Math { operands: args, .. }
            | tir::ExprKind::Interpolate { parts: args, .. } => {
                for arg in args {
                    self.expr(arg);
                }
            }
            tir::ExprKind::StructField { base: x, .. }
            | tir::ExprKind::Wrap(x)
            | tir::ExprKind::ToAny(x)
            | tir::ExprKind::Convert { operand: x, .. }
            | tir::ExprKind::Print { operand: x, .. }
            | tir::ExprKind::Dbg { operand: x, .. }
            | tir::ExprKind::Panic(x)
            | tir::ExprKind::Len(x)
            | tir::ExprKind::Chars(x)
            | tir::ExprKind::Bytes(x)
            | tir::ExprKind::ToBytes { value: x, .. }
            | tir::ExprKind::FromBytes { bytes: x, .. }
            | tir::ExprKind::Words(x)
            | tir::ExprKind::Lines(x)
            | tir::ExprKind::FromChars(x)
            | tir::ExprKind::Unary { operand: x, .. }
            | tir::ExprKind::Move { operand: x } => self.expr(x),
            tir::ExprKind::File { args, .. } => args.iter().for_each(|arg| self.expr(arg)),
            tir::ExprKind::Pop { place, .. } => self.place(place),
            tir::ExprKind::Assert { kind, message, .. } => {
                match kind {
                    tir::AssertKind::Bool(cond) => self.expr(cond),
                    tir::AssertKind::Compare { lhs, rhs, .. } => {
                        self.expr(lhs);
                        self.expr(rhs);
                    }
                }
                if let Some(message) = message {
                    self.expr(message);
                }
            }
            tir::ExprKind::ArrayFill { value: a, len: b }
            | tir::ExprKind::Index { base: a, index: b }
            | tir::ExprKind::Concat { lhs: a, rhs: b }
            | tir::ExprKind::Equal { lhs: a, rhs: b, .. } => {
                self.expr(a);
                self.expr(b);
            }
            tir::ExprKind::Slice {
                base, start, end, ..
            } => {
                self.expr(base);
                for bound in start.iter().chain(end) {
                    self.expr(bound);
                }
            }
            tir::ExprKind::Binary { op, lhs, rhs, .. } => {
                self.expr(lhs);
                if matches!(op, tir::BinaryOp::And | tir::BinaryOp::Or) {
                    self.conditionally(|walk| walk.expr(rhs));
                } else {
                    self.expr(rhs);
                }
            }
            // A chain stops at its first false comparison.
            tir::ExprKind::Compare { operands, .. } => {
                for (i, operand) in operands.iter().enumerate() {
                    if i < 2 {
                        self.expr(operand);
                    } else {
                        self.conditionally(|walk| walk.expr(operand));
                    }
                }
            }
            tir::ExprKind::If {
                clauses,
                then_block,
                else_block,
                ..
            } => {
                for clause in clauses {
                    self.expr(clause.expr());
                }
                self.conditionally(|walk| {
                    walk.block(then_block);
                    if let Some(block) = else_block {
                        walk.block(block);
                    }
                });
            }
            tir::ExprKind::IfSome {
                scrutinee,
                then_block,
                else_block,
                ..
            } => {
                self.expr(scrutinee);
                self.conditionally(|walk| {
                    walk.block(then_block);
                    if let Some(block) = else_block {
                        walk.block(block);
                    }
                });
            }
            tir::ExprKind::Is { scrutinee, .. } => self.expr(scrutinee),
            tir::ExprKind::Match {
                scrutinee, arms, ..
            } => {
                self.expr(scrutinee);
                self.conditionally(|walk| {
                    for arm in arms {
                        if let Some(guard) = &arm.guard {
                            walk.expr(guard);
                        }
                        walk.block(&arm.body);
                    }
                });
            }
            tir::ExprKind::Loop { body: block, .. } => self.conditionally(|walk| walk.block(block)),
            tir::ExprKind::Break {
                value: Some(value), ..
            } => self.expr(value),
            tir::ExprKind::Return(value) => {
                if let Some(value) = value {
                    self.expr(value);
                }
            }
            tir::ExprKind::Block(block) => self.block(block),
            tir::ExprKind::MutCall {
                call,
                muts,
                back,
                apart,
                safe,
            } => {
                if let Some(safe) = safe {
                    self.place(&safe.place);
                    self.block(&safe.lets);
                }
                for m in muts {
                    for stmt in &m.setup {
                        self.stmt(stmt);
                    }
                    self.expr(&m.read);
                }
                for test in apart {
                    for (lhs, rhs) in &test.pairs {
                        self.expr(lhs);
                        self.expr(rhs);
                    }
                }
                self.expr(call);
                self.block(back);
            }
        }
        if !self.pure(e, true) {
            self.effect = true;
        }
    }

    /// Whether `e` has no effect and cannot panic; and, unless `reads`, reads no field and no
    /// mutable local either.
    #[expect(
        clippy::too_many_lines,
        reason = "one arm per TIR expression kind keeps purity rules in one place"
    )]
    fn pure(&self, e: &tir::Expr, reads: bool) -> bool {
        let int = matches!(e.ty.kind(), TypeKind::Int(_));
        let all = |parts: &[tir::Expr]| parts.iter().all(|part| self.pure(part, reads));
        match &e.kind {
            tir::ExprKind::Int(_)
            | tir::ExprKind::Float(_)
            | tir::ExprKind::Bool(_)
            | tir::ExprKind::Char(_)
            | tir::ExprKind::Str(_)
            | tir::ExprKind::ByteStr(_)
            | tir::ExprKind::None
            | tir::ExprKind::Unit => true,
            tir::ExprKind::Local(local) => reads || !self.locals[local.0].mutable,
            tir::ExprKind::StructField { base, .. } => reads && self.pure(base, reads),
            tir::ExprKind::Call { func, args, .. } => self.pure_calls[func.0] && all(args),
            tir::ExprKind::InterfaceCall { .. }
            | tir::ExprKind::DynCall { .. }
            | tir::ExprKind::FuncRef { .. }
            | tir::ExprKind::Closure { .. }
            | tir::ExprKind::CallValue { .. }
            | tir::ExprKind::Print { .. }
            | tir::ExprKind::Dbg { .. }
            | tir::ExprKind::Panic(_)
            | tir::ExprKind::Assert { .. }
            | tir::ExprKind::ReadLine
            | tir::ExprKind::File { .. }
            | tir::ExprKind::MainFailed { .. }
            | tir::ExprKind::TypeName(_)
            | tir::ExprKind::Index { .. }
            | tir::ExprKind::Slice { .. }
            | tir::ExprKind::Loop { .. }
            | tir::ExprKind::Break { .. }
            | tir::ExprKind::Continue { .. }
            | tir::ExprKind::Return(_)
            | tir::ExprKind::MutCall { .. }
            | tir::ExprKind::Move { .. }
            | tir::ExprKind::Pop { .. } => false,
            // An `i64` negation or arithmetic whose value is not known may overflow.
            // Checked shifts may panic when the amount is out of range.
            tir::ExprKind::Unary { op, operand } => {
                (!int
                    || matches!(op, tir::UnaryOp::Not | tir::UnaryOp::BitNot)
                    || self.value(e).is_some())
                    && self.pure(operand, reads)
            }
            tir::ExprKind::Binary { op, lhs, rhs, .. } => {
                (!int
                    || matches!(
                        op,
                        tir::BinaryOp::BitAnd
                            | tir::BinaryOp::BitOr
                            | tir::BinaryOp::BitXor
                            | tir::BinaryOp::ShlUnchecked
                            | tir::BinaryOp::ShrUnchecked
                            | tir::BinaryOp::ShrZeroUnchecked
                    )
                    || (*op == tir::BinaryOp::Add && matches!(lhs.kind, tir::ExprKind::Int(0)))
                    || self.value(e).is_some())
                    && self.pure(lhs, reads)
                    && self.pure(rhs, reads)
            }
            tir::ExprKind::Math { op, operands } => {
                !(int && *op == tir::MathOp::Abs) && all(operands)
            }
            tir::ExprKind::ArrayFill { value, len } => {
                self.value(len).is_some_and(|n| n >= 0) && self.pure(value, reads)
            }
            tir::ExprKind::Struct { args, .. }
            | tir::ExprKind::Variant { args, .. }
            | tir::ExprKind::ArrayLit(args)
            | tir::ExprKind::Interpolate { parts: args, .. }
            | tir::ExprKind::Compare { operands: args, .. } => all(args),
            tir::ExprKind::Wrap(x)
            | tir::ExprKind::ToAny(x)
            | tir::ExprKind::Convert { operand: x, .. }
            | tir::ExprKind::Len(x)
            | tir::ExprKind::Chars(x)
            | tir::ExprKind::Bytes(x)
            | tir::ExprKind::ToBytes { value: x, .. }
            | tir::ExprKind::FromBytes { bytes: x, .. }
            | tir::ExprKind::Words(x)
            | tir::ExprKind::Lines(x)
            | tir::ExprKind::FromChars(x) => self.pure(x, reads),
            tir::ExprKind::Concat { lhs: a, rhs: b }
            | tir::ExprKind::Equal { lhs: a, rhs: b, .. } => {
                self.pure(a, reads) && self.pure(b, reads)
            }
            tir::ExprKind::If {
                clauses,
                then_block,
                else_block,
                ..
            } => {
                clauses.iter().all(|c| self.pure(c.expr(), reads))
                    && self.pure_block(then_block, reads)
                    && else_block
                        .as_ref()
                        .is_none_or(|block| self.pure_block(block, reads))
            }
            tir::ExprKind::IfSome {
                scrutinee,
                then_block,
                else_block,
                ..
            } => {
                self.pure(scrutinee, reads)
                    && self.pure_block(then_block, reads)
                    && else_block
                        .as_ref()
                        .is_none_or(|block| self.pure_block(block, reads))
            }
            tir::ExprKind::Is { scrutinee, .. } => self.pure(scrutinee, reads),
            tir::ExprKind::Match {
                scrutinee, arms, ..
            } => {
                self.pure(scrutinee, reads)
                    && arms.iter().all(|arm| {
                        arm.guard.as_ref().is_none_or(|g| self.pure(g, reads))
                            && self.pure_block(&arm.body, reads)
                    })
            }
            tir::ExprKind::Block(block) => self.pure_block(block, reads),
        }
    }

    /// Whether `block` is pure: no statement but the `let`s the checker writes, of a chain's
    /// operands for one, and a pure value.
    fn pure_block(&self, block: &tir::Block, reads: bool) -> bool {
        block
            .stmts
            .iter()
            .all(|stmt| matches!(stmt, tir::Stmt::Let { init, .. } if self.pure(init, reads)))
            && block
                .value
                .as_deref()
                .is_none_or(|value| self.pure(value, reads))
    }

    /// The value of an integer `e` of literals, negations, arithmetic and the `r<n>` whose
    /// value is known, if no step overflows or divides by zero.
    fn value(&self, e: &tir::Expr) -> Option<i128> {
        let value = if let tir::ExprKind::Int(n) = &e.kind {
            Some(*n)
        } else if let tir::ExprKind::Local(local) = &e.kind {
            self.values.get(&local.0).copied()
        } else if let tir::ExprKind::Unary {
            op: tir::UnaryOp::Neg,
            operand,
        } = &e.kind
        {
            self.value(operand)?.checked_neg()
        } else if let tir::ExprKind::Unary {
            op: tir::UnaryOp::BitNot,
            operand,
        } = &e.kind
        {
            let int = e.ty.int_type()?;
            Some(check::bit_not_int(self.value(operand)?, int))
        } else if let tir::ExprKind::Binary { op, lhs, rhs, .. } = &e.kind {
            let (l, r) = (self.value(lhs)?, self.value(rhs)?);
            if let Some(int) = e.ty.int_type()
                && int.is_signed()
                && matches!(op, tir::BinaryOp::Div | tir::BinaryOp::Rem)
                && l == int.min()
                && r == -1
            {
                return None;
            }
            match op {
                tir::BinaryOp::Add | tir::BinaryOp::AddUnchecked => l.checked_add(r),
                tir::BinaryOp::Sub => l.checked_sub(r),
                tir::BinaryOp::Mul => l.checked_mul(r),
                tir::BinaryOp::Div => l.checked_div(r),
                tir::BinaryOp::Rem => l.checked_rem(r),
                tir::BinaryOp::BitAnd
                | tir::BinaryOp::BitOr
                | tir::BinaryOp::BitXor
                | tir::BinaryOp::Shl
                | tir::BinaryOp::ShlUnchecked
                | tir::BinaryOp::Shr
                | tir::BinaryOp::ShrUnchecked
                | tir::BinaryOp::ShrZero
                | tir::BinaryOp::ShrZeroUnchecked => {
                    check::fold_int_binary(*op, l, r, e.ty.int_type()?)
                }
                tir::BinaryOp::And | tir::BinaryOp::Or => None,
            }
        } else if let tir::ExprKind::Block(block) = &e.kind
            && block.stmts.is_empty()
        {
            self.value(block.value.as_deref()?)
        } else {
            None
        };
        value.filter(|&n| e.ty.int_type().is_some_and(|int| int.contains(n)))
    }
}

#[test]
fn lets_value_should_reject_each_overflowing_step() {
    // GIVEN an empty Lets tracker and an i64 binary expression helper
    let lets = Lets::new(&[], &[]);
    let span = crate::source::Span::new(0, 1);
    let bin = |op, lhs, rhs| {
        tir::Expr::new(
            tir::ExprKind::Binary {
                op,
                lhs: Box::new(tir::Expr::new(tir::ExprKind::Int(lhs), Type::I64, span)),
                rhs: Box::new(tir::Expr::new(tir::ExprKind::Int(rhs), Type::I64, span)),
                cover: None,
            },
            Type::I64,
            span,
        )
    };
    let i64_min = i128::from(i64::MIN);
    let i64_max = i128::from(i64::MAX);

    // WHEN evaluating overflowing and valid i64 steps
    // THEN overflowing steps return None and valid remainder returns Some(0)
    assert_eq!(lets.value(&bin(tir::BinaryOp::Rem, i64_min, -1)), None);
    assert_eq!(lets.value(&bin(tir::BinaryOp::Div, i64_min, -1)), None);
    assert_eq!(lets.value(&bin(tir::BinaryOp::Add, i64_max, 1)), None);
    assert_eq!(
        lets.value(&bin(tir::BinaryOp::Rem, i64_min + 1, -1)),
        Some(0)
    );
}

#[test]
fn lets_value_should_fold_bitwise_not_and_and_inside_negation_and_arithmetic() {
    // GIVEN an empty Lets tracker and i64 expression helpers
    let lets = Lets::new(&[], &[]);
    let span = crate::source::Span::new(0, 1);
    let lit = |n| tir::Expr::new(tir::ExprKind::Int(n), Type::I64, span);
    let unary = |op, operand| {
        tir::Expr::new(
            tir::ExprKind::Unary {
                op,
                operand: Box::new(operand),
            },
            Type::I64,
            span,
        )
    };
    let bin = |op, lhs, rhs| {
        tir::Expr::new(
            tir::ExprKind::Binary {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
                cover: None,
            },
            Type::I64,
            span,
        )
    };

    // WHEN evaluating `~0` and `1 & 2` inside negation and addition
    let bit_not_zero = unary(tir::UnaryOp::BitNot, lit(0));
    let neg_bit_not_zero = unary(tir::UnaryOp::Neg, bit_not_zero.clone());
    let bit_and = bin(tir::BinaryOp::BitAnd, lit(1), lit(2));
    let add_bit_and = bin(tir::BinaryOp::Add, bit_and.clone(), lit(3));
    let shift_left = bin(tir::BinaryOp::ShlUnchecked, lit(1), lit(4));
    let shift_right = bin(tir::BinaryOp::ShrUnchecked, lit(-16), lit(2));
    let shr_zero_expr = bin(tir::BinaryOp::ShrZeroUnchecked, lit(-16), lit(60));
    let shl_out_of_range = bin(tir::BinaryOp::Shl, lit(1), lit(64));

    // THEN each valid bitwise step folds and out-of-range shifts return None
    assert_eq!(lets.value(&bit_not_zero), Some(-1));
    assert_eq!(lets.value(&neg_bit_not_zero), Some(1));
    assert_eq!(lets.value(&bit_and), Some(0));
    assert_eq!(lets.value(&add_bit_and), Some(3));
    assert_eq!(lets.value(&shift_left), Some(16));
    assert_eq!(lets.value(&shift_right), Some(-4));
    assert_eq!(lets.value(&shr_zero_expr), Some(15));
    assert_eq!(lets.value(&shl_out_of_range), None);
}

#[test]
fn every_rewrite_should_meet_its_condition() {
    // Each condition is checked on the rewritten copy itself, apart from the flags the
    // generator chose it by. A `C<n>` that does not fold, or folds through an overflowing step,
    // fails to check (E0086, E0088), so checking clean covers the Const rewrite.
    let (mut lets_seen, mut broken, mut misplaced) = (0, Vec::new(), Vec::new());
    search_seeds(SEEDS, |n| {
        let g = generate(&seed(n));
        let (ast, program) = checked(&g.rewritten);
        let mut walk = Walk {
            source: g.rewritten,
            ..Walk::default()
        };
        walk.ast(&ast);
        misplaced.extend(walk.misplaced);
        let pure_calls = pure_calls(&program);
        for f in &program.functions {
            let mut lets = Lets::new(&f.locals, &pure_calls);
            lets.block(&f.body);
            lets_seen += lets.checked;
            broken.extend(lets.broken.into_iter().map(|b| format!("{}: {b}", f.name)));
        }
        lets_seen > 0
    });
    assert!(lets_seen > 0, "no copy holds a `let r<n>`");
    assert!(broken.is_empty(), "{broken:#?}");
    assert!(misplaced.is_empty(), "{misplaced:#?}");
}

/// A site where every rewrite keeps the meaning: each test below breaks one condition.
const ANY: Site = Site {
    pure: true,
    unconditional: true,
    folds: true,
    in_const: false,
    place: false,
    last: false,
};

/// Asserts that `rewrite` is allowed at `ANY` but not at `site`.
fn refused(rewrite: Rewrite, site: &Site) {
    assert!(
        allowed(rewrite, &ANY),
        "{rewrite:?} should be allowed where it keeps the meaning"
    );
    assert!(
        !allowed(rewrite, site),
        "{rewrite:?} should not be allowed here"
    );
}

#[test]
fn let_binding_should_skip_a_mutated_name() {
    // `print({ n = 2; n })`: a `let` before the statement would read `n` before it is 2.
    // `allowed` sees only an impure site; that the generator marks a `mut` local impure is
    // `every_rewrite_should_meet_its_condition`'s to check.
    refused(Rewrite::Let, &Site { pure: false, ..ANY });
}

#[test]
fn let_binding_skips_a_short_circuit() {
    // `false && (1 / 0 == 0)`: a `let` before the statement would divide by zero.
    refused(
        Rewrite::Let,
        &Site {
            unconditional: false,
            ..ANY
        },
    );
}

#[test]
fn let_binding_should_skip_a_field_read() {
    // `print({ p.x = 2; p.x })`: a field is a read of what may be assigned, as a `mut` local is.
    // `allowed` sees only an impure site; that the generator marks a field read impure is
    // `every_rewrite_should_meet_its_condition`'s to check.
    refused(Rewrite::Let, &Site { pure: false, ..ANY });
}

#[test]
fn no_block_in_a_const() {
    refused(
        Rewrite::Block,
        &Site {
            in_const: true,
            ..ANY
        },
    );
}

#[test]
fn no_block_as_a_place() {
    refused(Rewrite::Block, &Site { place: true, ..ANY });
}

#[test]
fn dead_branch_never_ends_a_block() {
    // `fn f() -> i64 { 4 }`: an `if false` after the `4` would end the block in a unit.
    refused(Rewrite::DeadIf, &Site { last: true, ..ANY });
}

#[test]
fn no_const_with_an_overflowing_step() {
    refused(
        Rewrite::Const,
        &Site {
            folds: false,
            ..ANY
        },
    );
}

#[test]
fn let_binding_should_keep_the_type() {
    // `255` where a `u8` is expected: unannotated, `let r = 255` would be an `i64`.
    let mut w = Writer::default();
    w.text("fn main() {");
    w.line();
    let statement = w.begin();
    w.text("let v1: u8 = ");
    let value = w.mark();
    w.text("255");
    w.bind(value, &Ty::Int(IntType::U8));
    w.end(statement, false);
    w.line();
    w.text("print(v1)\n}\n");
    assert_eq!(
        w.out.rewritten,
        "fn main() {\nlet r1: u8 = 255\nlet v1: u8 = r1\nprint(v1)\n}\n"
    );
    checked(&w.out.rewritten);
}

#[test]
fn a_known_site_should_give_a_value_and_a_panic_of_each_type() {
    // Over the seeds, a known site of each type gives a value, and one panics (decision 3). A
    // `u8` site that panics is rare, so this test reads 50% more seeds than the others.
    let mut kinds = FxHashSet::default();
    let kinds_wanted: [(&str, bool); 4] =
        [("i64", false), ("i64", true), ("u8", false), ("u8", true)];
    // What no seed has yet: the search stops when it is empty, and the assertion prints it.
    let absent = |kinds: &FxHashSet<(String, bool)>| -> Vec<String> {
        (kinds_wanted.iter())
            .filter(|&&(ty, panics)| !kinds.contains(&(ty.to_string(), panics)))
            .map(|&(ty, panics)| {
                let answer = if panics { "panics" } else { "gives a value" };
                format!("no seed has a known site of `{ty}` that {answer}")
            })
            .collect()
    };
    search_seeds(SEEDS * 3 / 2, |n| {
        let g = generate(&seed(n));
        for known in &g.known {
            let head = format!("fn {}(a: ", known.marker);
            let at = g
                .program
                .find(&head)
                .expect("a known site should have its function");
            let ty = &g.program[at + head.len()..]
                .split(',')
                .next()
                .unwrap_or_default();
            let panics = matches!(known.answer, Answer::Panic(_));
            kinds.insert((ty.to_string(), panics));
        }
        absent(&kinds).is_empty()
    });
    let absent = absent(&kinds);
    assert!(absent.is_empty(), "{absent:#?}");
}

#[test]
fn known_sites_should_take_every_count_and_negative_arguments() {
    // Up to `MAX_KNOWN` sites, whose `i64` arguments include `-1`, the least `i64` and drawn
    // negatives, written `(-n)`.
    let (mut most, mut negatives) = (0, FxHashSet::default());
    // What no seed has yet: the search stops when it is empty, and the assertion prints it.
    let absent = |most: usize, negatives: &FxHashSet<i128>| -> Vec<String> {
        let mut absent = Vec::new();
        if most != MAX_KNOWN {
            absent.push(format!("no seed has {MAX_KNOWN} known sites"));
        }
        if !negatives.contains(&-1) {
            absent.push("no known call takes `(-1)`".to_string());
        }
        if !negatives.contains(&i128::from(i64::MIN)) {
            absent.push("no known call takes the least `i64`".to_string());
        }
        if !negatives.iter().any(|n| (-1_000..-1).contains(n)) {
            absent.push("no known call takes a drawn negative".to_string());
        }
        absent
    };
    search_seeds(SEEDS, |n| {
        let g = generate(&seed(n));
        most = most.max(g.known.len());
        let main = g.program.split("\nfn k").next().unwrap_or_default();
        let calls = main
            .lines()
            .filter(|line| line.contains("print(\"@k") || line.contains("print(k"));
        for call in calls {
            for arg in call.split("(-").skip(1) {
                let digits = arg.split(')').next().unwrap_or_default();
                negatives.extend(digits.parse::<i128>().map(|n| -n));
            }
        }
        absent(most, &negatives).is_empty()
    });
    let absent = absent(most, &negatives);
    assert!(absent.is_empty(), "{absent:#?}\n{negatives:?}");
}

#[test]
fn a_panic_site_should_not_follow_a_return() {
    // A `return` in `main` may end the run before the site's call, with no panic to show that
    // it was never reached (decision 3). Only about one seed in 50 both returns from `main` and
    // draws a panic site, so this takes 256.
    let mut returning = 0;
    search_seeds(256, |n| {
        let g = generate(&seed(n));
        let main = g.program.split("fn main(").nth(1).unwrap_or_default();
        let main = main.split("\nfn k").next().unwrap_or_default();
        if main.contains("return") {
            returning += 1;
            let panics = g.known.iter().any(|k| matches!(k.answer, Answer::Panic(_)));
            assert!(!panics, "a panic site follows a `return`:\n{}", g.program);
        }
        returning > 0
    });
    assert!(returning > 0, "no seed's `main` returns");
}

#[test]
fn rewrites_are_rare() {
    // Each expression and statement is rewritten about one time in 8 (decision 2), so the copy
    // costs its builds not much more than the program: about 1.6 times its size, against over
    // 2 when every one is.
    let (mut program, mut rewritten, mut swaps, mut ifs) = (0, 0, 0, 0);
    for data in seeds() {
        let g = generate(&data);
        program += g.program.len();
        rewritten += g.rewritten.len();
        swaps += g.made.iter().filter(|&&made| made == Rewrite::Swap).count();
        ifs += g.program.matches("} else {").count();
    }
    assert!(
        rewritten < 2 * program,
        "{rewritten} bytes rewritten of {program}"
    );
    // About 80 of 4,000 `else`s swap, against over 500 when each `if` that may swap does.
    assert!(swaps * 16 < ifs, "{swaps} swaps of {ifs} `else`s");
}

#[test]
fn known_answers_should_be_integer() {
    // Decision 11: a known answer depends on no inexact value. A known function's parameters,
    // locals and result are integers, and each call of it takes integer literals.
    let mut calls = 0;
    search_seeds(SEEDS, |n| {
        let g = generate(&seed(n));
        let (_, program) = checked(&g.program);
        let known: Vec<usize> = g
            .known
            .iter()
            .map(|k| {
                program
                    .functions
                    .iter()
                    .position(|f| f.name == k.marker)
                    .expect("a known site should have its function")
            })
            .collect();
        for &f in &known {
            let f = &program.functions[f];
            let types = f.locals.iter().map(|local| local.ty).chain([f.ret]);
            for ty in types {
                assert!(
                    matches!(ty.kind(), TypeKind::Int(_)),
                    "`{}` holds a {ty:?}",
                    f.name
                );
            }
        }
        // Each site prints its call in a statement of `main`: `print("@k<n> {k<n>(x, y)}")`
        // or `print(k<n>(x, y))`.
        let main = program
            .functions
            .iter()
            .find(|f| f.name == "main")
            .expect("a program should have `main`");
        let pure_calls = pure_calls(&program);
        let lets = Lets::new(&main.locals, &pure_calls);
        let printed = main.body.stmts.iter().filter_map(|stmt| match stmt {
            tir::Stmt::Expr(e) => Some(e),
            tir::Stmt::Let { .. }
            | tir::Stmt::Assign { .. }
            | tir::Stmt::Append { .. }
            | tir::Stmt::Push { .. }
            | tir::Stmt::Compound { .. }
            | tir::Stmt::LetElse { .. }
            | tir::Stmt::ForArray { .. }
            | tir::Stmt::ForIter { .. } => None,
        });
        let mut sites = 0;
        for e in printed.chain(main.body.value.as_deref()) {
            let tir::ExprKind::Print { operand, .. } = &e.kind else {
                continue;
            };
            let parts = if let tir::ExprKind::Interpolate { parts, .. } = &operand.kind {
                &parts[..]
            } else {
                std::slice::from_ref(&**operand)
            };
            for part in parts {
                if let tir::ExprKind::Call { func, args, .. } = &part.kind
                    && known.contains(&func.0)
                {
                    sites += 1;
                    for arg in args {
                        assert!(lets.value(arg).is_some(), "a known call takes {arg:?}");
                    }
                }
            }
        }
        assert_eq!(
            sites,
            g.known.len(),
            "each known site should call its function once"
        );
        calls += sites;
        calls > 0
    });
    assert!(calls > 0, "no seed calls a known function");
}

/// A class or an enum conforms to a generated interface in its declaration list or in an
/// `extend` block, and the four forms all occur.
#[test]
fn generated_conformances_should_reach_every_form() {
    let mut forms = FxHashSet::default();
    search_seeds(SEEDS, |n| {
        let program = parsed(&generate(&seed(n)).plain);
        let enums: FxHashSet<&str> = program
            .items
            .iter()
            .filter_map(|item| match item {
                ast::Item::Enum(e) => Some(e.name.name.as_str()),
                _ => None,
            })
            .collect();
        for item in &program.items {
            let form = match item {
                ast::Item::Struct(s) if !s.conforms.is_empty() => "a struct lists an interface",
                ast::Item::Enum(e) if !e.conforms.is_empty() => "an enum lists an interface",
                ast::Item::Extend(x) if x.interface.is_some() => {
                    let target = match &x.target.kind {
                        ast::TypeKind::Name(name) => Some(name.as_str()),
                        ast::TypeKind::Applied(app) => Some(app.name.as_str()),
                        _ => None,
                    };
                    if target.is_some_and(|name| enums.contains(name)) {
                        "a block gives an enum an interface"
                    } else {
                        "a block gives a struct an interface"
                    }
                }
                _ => continue,
            };
            forms.insert(form);
        }
        forms.len() == 4
    });
    assert_eq!(forms.len(), 4, "{forms:?}");
}

/// The walk marks a bound that lists two interfaces, a generic class with a bound and a call
/// through an inherited bound, and only those.
#[test]
fn the_walk_should_mark_what_bounds_hold() {
    let interfaces = "interface Named {\n    fn name(self) -> string\n}\ninterface Shape: Named {\n    fn area(self) -> f64\n}\nstruct C: Shape {\n    fn name(self) -> string { \"c\" }\n    fn area(self) -> f64 { 1.0 }\n}\n";
    let keys = [
        "reach: a bound lists two interfaces with `&`",
        "reach: a call goes through an inherited bound",
    ];
    let marked = |rest: &str| {
        let mut walk = Walk::default();
        walk.program(&format!("{interfaces}{rest}fn main() {{}}\n"));
        keys.map(|key| walk.seen.contains(key))
    };
    // One bound, named by the call: none.
    assert_eq!(
        marked("fn f<T: Named>(x: T) -> string {\n    x.name()\n}\n"),
        [false, false]
    );
    // The call names `Named`, and the bound `Shape`, which inherits it.
    assert_eq!(
        marked("fn f<T: Shape>(x: T) -> string {\n    x.name()\n}\n"),
        [false, true]
    );
    assert_eq!(
        marked("fn f<T: Shape & Named>(x: T) -> f64 {\n    x.area()\n}\n"),
        [true, false]
    );
    // A method of the name of a function, after it, does not take its bounds.
    assert_eq!(
        marked(
            "fn f<T: Named>(x: T) -> string {\n    x.name()\n}\nstruct H {\n    fn f(self) -> i64 { 1 }\n}\n"
        ),
        [false, false]
    );
}

/// The walk marks a function whose first parameter is a bare bounded type parameter and whose
/// later parameter names it inside another type, and no other.
#[test]
fn the_walk_should_mark_a_bounded_type_parameter_named_bare_then_inside_other_types() {
    let key = "reach: a bounded type parameter is named bare, then inside other types";
    for (function, expected) in [
        ("fn f<T: Eq>(a: T, b: [T]) {}", true),
        ("fn f<T: Eq>(a: T, b: T?) {}", true),
        ("fn f<T: Eq>(a: T, b: i64, c: [T?]) {}", true),
        ("fn f<T: Eq, U>(a: U, b: T) {}", false),
        ("fn f<T, U: Eq>(a: U, b: [T], c: Box<U>) {}", true),
        // No bound.
        ("fn f<T>(a: T, b: [T]) {}", false),
        // The bound is on another parameter.
        ("fn f<T, U: Eq>(a: T, b: [T], c: U) {}", false),
        // Only bare.
        ("fn f<T: Eq>(a: T, b: T) {}", false),
        // Not first.
        ("fn f<T: Eq>(a: [T], b: T) {}", false),
        ("fn f<T: Eq>(a: i64, b: T, c: [T]) {}", false),
        // Never inside another type.
        ("fn f<T: Eq>(a: T, b: i64) {}", false),
        ("fn f<T: Eq>() {}", false),
        // `Self` is no mention of `T`.
        (
            "struct Own {\n    fn m<T: Eq>(self, a: T, b: Self) {}\n}",
            false,
        ),
    ] {
        let program = format!("struct Box<T> {{ v: T }}\n{function}\nfn main() {{}}\n");
        assert_eq!(marked(&program).contains(key), expected, "{function}");
    }
}

/// A call through a bound that writes interface arguments is no call through an inherited bound,
/// and one through the bound of a sub-interface that writes them is.
#[test]
fn the_walk_should_mark_an_inherited_bound_by_the_interface_it_names() {
    let decls = "interface Conv<T> {\n    fn convert(self) -> T\n}\ninterface Sub: Conv<i64> {}\nstruct B: Sub {\n    fn convert(self) -> i64 { 1 }\n}\n";
    let key = "reach: a call goes through an inherited bound";
    let marked = |rest: &str| {
        let mut walk = Walk::default();
        walk.program(&format!("{decls}{rest}fn main() {{}}\n"));
        walk.seen.contains(key)
    };
    assert!(!marked(
        "fn f<T: Conv<i64>>(x: T) -> i64 {\n    x.convert()\n}\n"
    ));
    assert!(marked("fn f<T: Sub>(x: T) -> i64 {\n    x.convert()\n}\n"));
    // The bound of the receiver's parameter counts, not the bounds of the others.
    assert!(marked(
        "fn f<T: Sub, U: Conv<i64>>(x: T, y: U) -> i64 {\n    x.convert()\n}\n"
    ));
    assert!(!marked(
        "fn f<T: Sub, U: Conv<i64>>(x: T, y: U) -> i64 {\n    y.convert()\n}\n"
    ));
    // A generic method, a method of a generic class and a block, each with its own bounds.
    assert!(marked(
        "struct H {\n    fn m<T: Sub>(self, x: T) -> i64 { x.convert() }\n}\n"
    ));
    assert!(!marked(
        "struct H {\n    fn m<T: Conv<i64>>(self, x: T) -> i64 { x.convert() }\n}\n"
    ));
    assert!(marked(
        "struct H<T: Sub> {\n    v: T\n    fn m(self) -> i64 { self.v.convert() }\n}\n"
    ));
    assert!(marked(
        "struct R<T> {\n    v: T\n}\nextend<T: Sub> R<T> {\n    fn m(self) -> i64 { self.v.convert() }\n}\n"
    ));
    let pair = "struct P<T, U> {\n    v: T\n    w: U\n}\nextend<T: Sub, U: Conv<i64>> P<T, U> {\n";
    assert!(!marked(&format!(
        "{pair}    fn m(self) -> i64 {{ self.w.convert() }}\n}}\n"
    )));
    assert!(marked(&format!(
        "{pair}    fn m(self) -> i64 {{ self.v.convert() }}\n}}\n"
    )));
}

/// The walk marks an `extend` block over a generic type that a call reaches, a conditional
/// conformance and a block over one instantiation, and only those.
#[test]
fn the_walk_should_mark_what_extension_holds() {
    let decls = "interface Named {\n    fn name(self) -> string\n}\nstruct C: Named {\n    fn name(self) -> string { \"c\" }\n}\nstruct R<T> {\n    v: T\n}\n";
    let keys = [
        "reach: a generic `extend` block is called",
        "reach: a conditional conformance holds through a bound",
        "reach: an `extend` block extends one instantiation",
    ];
    let marked = |rest: &str| {
        let mut walk = Walk::default();
        walk.program(&format!("{decls}{rest}"));
        keys.map(|key| walk.seen.contains(key))
    };
    // A block over every `T` that nothing calls, and a method of the class that something does.
    assert_eq!(
        marked("extend<T> R<T> {\n    fn top(self) -> T { self.v }\n}\nfn main() {}\n"),
        [false, false, false]
    );
    assert_eq!(
        marked(
            "struct P<T> {\n    v: T\n    fn top(self) -> T { self.v }\n}\nfn main() {\n    print(P(v: 1).top())\n}\n"
        ),
        [false, false, false]
    );
    assert_eq!(
        marked(
            "extend<T> R<T> {\n    fn top(self) -> T { self.v }\n}\nfn main() {\n    print(R(v: 1).top())\n}\n"
        ),
        [true, false, false]
    );
    // A conditional conformance that nothing meets a bound with is declared, not used.
    let block = "extend<T: Named> R<T>: Named {\n    fn name(self) -> string { \"r\" }\n}\nfn show<T: Named>(x: T) -> string {\n    x.name()\n}\nfn keep<T>(x: T) -> T {\n    x\n}\n";
    assert_eq!(
        marked(&format!("{block}fn main() {{}}\n")),
        [false, false, false]
    );
    // A bound met by the conditional conformance, and not by the class's own, or not by a bound.
    assert_eq!(
        marked(&format!(
            "{block}fn main() {{\n    print(show(R(v: C())))\n}}\n"
        )),
        [false, true, false]
    );
    assert_eq!(
        marked(&format!("{block}fn main() {{\n    print(show(C()))\n}}\n")),
        [false, false, false]
    );
    // The bound belongs to the first parameter: the block is met there, and not by the second.
    let two = "fn two<T: Named, U>(x: T, y: U) -> string {\n    x.name()\n}\n";
    assert_eq!(
        marked(&format!(
            "{block}{two}fn main() {{\n    print(two(R(v: C()), C()))\n}}\n"
        )),
        [false, true, false]
    );
    assert_eq!(
        marked(&format!(
            "{block}{two}fn main() {{\n    print(two(C(), R(v: C())))\n}}\n"
        )),
        [false, false, false]
    );
    assert_eq!(
        marked(&format!(
            "{block}fn main() {{\n    print(keep(R(v: C())).v.name())\n}}\n"
        )),
        [false, false, false]
    );
    assert_eq!(
        marked("extend R<i64> {\n    fn solo(self) -> i64 { 1 }\n}\nfn main() {}\n"),
        [false, false, true]
    );
}

/// Every interface that the generator writes is used: named in a live bound, or called through a
/// conformance. No generated program gives W0012 on an interface.
#[test]
fn generated_interfaces_should_be_used() {
    let mut interfaces = 0;
    search_seeds(SEEDS, |n| {
        let source = generate(&seed(n)).program;
        let (_, diagnostics) = crate::front_end::checked(&source);
        interfaces += source.matches("interface ").count();
        for d in &diagnostics {
            // The name of an interface follows its keyword.
            let unused =
                d.code().as_str() == "W0012" && source[..d.span().start()].ends_with("interface ");
            assert!(!unused, "an interface is never used in\n{source}");
        }
        interfaces > 0
    });
    assert!(interfaces > 0, "no seed writes an interface");
}

/// GIVEN the generated programs, and the methods among them that take `mut self`
/// WHEN the checker reads each program
/// THEN no `mut self` warns W0002: each method writes `self`, or calls a method that does
/// AND at least one random item outside `AnyStep`, `StepBox` and `StepEnum` takes `mut self`
#[test]
fn a_generated_mut_self_method_should_write_self() {
    let mut methods = 0;
    search_seeds(SEEDS, |n| {
        let generated = generate(&seed(n));
        let source = &generated.program;
        let (_, diagnostics) = crate::front_end::checked(source);
        let program = parsed(&generated.plain);
        for item in &program.items {
            match item {
                ast::Item::Interface(i) if i.name.name.as_str() != "AnyStep" => {
                    methods += i.methods.iter().filter(|m| m.mut_self.is_some()).count();
                }
                ast::Item::Struct(s) if s.name.name.as_str() != "StepBox" => {
                    methods += member_methods(&s.members)
                        .filter(|m| m.mut_self.is_some())
                        .count();
                }
                ast::Item::Enum(e) if e.name.name.as_str() != "StepEnum" => {
                    methods += e.methods.iter().filter(|m| m.mut_self.is_some()).count();
                }
                ast::Item::Extend(x) => {
                    methods += x.methods.iter().filter(|m| m.mut_self.is_some()).count();
                }
                _ => {}
            }
        }
        for d in &diagnostics {
            let unwritten = d.code().as_str() == "W0002" && &source[d.span().range()] == "self";
            assert!(!unwritten, "a `mut self` is never reassigned in\n{source}");
        }
        methods > 0
    });
    assert!(
        methods > 0,
        "no seed writes a random method that takes `mut self`"
    );
}

/// The methods among the members of a class or a struct.
fn member_methods(members: &[ast::Member]) -> impl Iterator<Item = &ast::Function> + Clone {
    members.iter().filter_map(|member| match member {
        ast::Member::Method(f) => Some(f),
        ast::Member::Field(_) => None,
    })
}

/// `source` without everything W0012 names, deleted all at once: each function, method, constant,
/// interface and `extend` block, and each conformance block of a deleted interface; and every
/// method of a class, a struct or an enum that W0012 names, which are dead too. The type stays: a
/// type that names it is not a use, so deleting it can break correct code. Gives the new text and
/// how many items it cut.
fn without_unused(source: &str) -> (String, usize) {
    let parsed = parser::parse(
        lexer::lex(source).expect("a generated program should lex"),
        false,
    );
    let prelude = prelude_program(PRELUDE_SOURCE);
    let (_, diagnostics) = check::check(&parsed.program, &prelude, source, &parsed.diagnostics);
    let unused: FxHashSet<usize> = (diagnostics.iter())
        .filter(|d| d.code().as_str() == "W0012")
        .map(|d| d.span().start())
        .collect();
    let program = parsed.program;
    let mut cuts: Vec<std::ops::Range<usize>> = Vec::new();
    let mut interfaces = FxHashSet::default();
    let mut methods: Vec<&ast::Function> = Vec::new();
    // The methods of a class, a struct or an enum that nothing builds: W0012 names the type and
    // not them, and they are dead too.
    let mut dead_methods: Vec<&ast::Function> = Vec::new();
    let dead_types: FxHashSet<&str> = (program.items.iter())
        .filter_map(|item| match item {
            ast::Item::Struct(st) => Some(&st.name),
            ast::Item::Enum(e) => Some(&e.name),
            _ => None,
        })
        .filter(|name| unused.contains(&name.span.start()))
        .map(|name| name.name.as_str())
        .collect();
    for item in &program.items {
        match item {
            ast::Item::Function(f) => methods.push(f),
            ast::Item::Struct(st) => {
                let held = member_methods(&st.members);
                if unused.contains(&st.name.span.start()) {
                    dead_methods.extend(held.clone());
                }
                methods.extend(held);
            }
            ast::Item::Enum(e) => {
                if unused.contains(&e.name.span.start()) {
                    dead_methods.extend(&e.methods);
                }
                methods.extend(&e.methods);
            }
            ast::Item::Extend(x) => {
                // W0012 reports a dead block at its keyword, and its methods not at all. A block
                // of a type that W0012 names is dead, and it is not reported.
                let target = x.target.to_string();
                let head = target.split('<').next().unwrap_or_default();
                if unused.contains(&x.keyword.start()) || dead_types.contains(head) {
                    cuts.push(x.span.range());
                }
                methods.extend(&x.methods);
            }
            ast::Item::Const(c) if unused.contains(&c.name.span.start()) => {
                let keyword = source[..c.name.span.start()].rfind("const");
                cuts.push(keyword.expect("a constant should follow `const`")..c.value.span.end());
            }
            // `generated_interfaces_should_be_used` fails first when W0012 names an interface, so
            // this arm runs only on a tree that already fails.
            ast::Item::Interface(i) if unused.contains(&i.name.span.start()) => {
                cuts.push(i.span.range());
                interfaces.insert(i.name.name.as_str().to_string());
            }
            ast::Item::Const(_) | ast::Item::Alias(_) | ast::Item::Interface(_) => {}
        }
    }
    for f in methods
        .into_iter()
        .filter(|f| unused.contains(&f.name.span.start()))
        .chain(dead_methods)
    {
        let start = f
            .attrs
            .first()
            .map_or_else(|| f.span.start(), |a| a.span.start());
        cuts.push(start..f.span.end());
    }
    for item in &program.items {
        if let ast::Item::Extend(x) = item
            && let Some(interface) = &x.interface
            && let written = interface.to_string()
            && interfaces.contains(written.split('<').next().unwrap_or_default())
        {
            cuts.push(x.span.range());
        }
    }
    // A block cut as a whole holds the methods cut inside it: keep the outer range.
    cuts.sort_by_key(|r| (r.start, std::cmp::Reverse(r.end)));
    let mut kept: Vec<std::ops::Range<usize>> = Vec::new();
    for cut in cuts {
        if kept.last().is_none_or(|last| last.end <= cut.start) {
            kept.push(cut);
        }
    }
    let mut text = source.to_string();
    for cut in kept.iter().rev() {
        text.replace_range(cut.clone(), "");
    }
    (text, kept.len())
}

/// Deleting what W0012 names, all at once, from the programs of `seeds` leaves programs with no
/// error. This holds for what the generator writes.
fn deleting_unused_should_leave_programs_that_check(seeds: impl Iterator<Item = Vec<u8>>) {
    let mut cut = 0;
    for data in seeds {
        let source = generate(&data).program;
        let (text, count) = without_unused(&source);
        cut += count;
        let (_, diagnostics) = crate::front_end::checked(&text);
        let errors: Vec<_> = (diagnostics.iter())
            .filter(|d| d.severity() == Severity::Error)
            .map(|d| d.code().as_str())
            .collect();
        assert!(
            errors.is_empty(),
            "{errors:?} after deleting what W0012 names from\n{source}\nleaving\n{text}"
        );
    }
    assert!(cut > 0, "no seed has anything for W0012 to name");
}

/// The seeds are split in four tests, so that nextest runs them in parallel.
#[test]
fn deleting_what_w0012_names_should_leave_a_program_that_checks_in_the_first_seeds() {
    deleting_unused_should_leave_programs_that_check(seeds().take(16));
}

#[test]
fn deleting_what_w0012_names_should_leave_a_program_that_checks_in_the_second_seeds() {
    deleting_unused_should_leave_programs_that_check(seeds().skip(16).take(16));
}

#[test]
fn deleting_what_w0012_names_should_leave_a_program_that_checks_in_the_third_seeds() {
    deleting_unused_should_leave_programs_that_check(seeds().skip(32).take(16));
}

#[test]
fn deleting_what_w0012_names_should_leave_a_program_that_checks_in_the_fourth_seeds() {
    deleting_unused_should_leave_programs_that_check(seeds().skip(48));
}

/// `shapes` calls every requirement of each interface that a generated type conforms to.
#[test]
fn generated_shapes_should_call_every_requirement_of_a_conformed_interface() {
    let mut calls = 0;
    search_seeds(SEEDS, |n| {
        let source = generate(&seed(n)).plain;
        let lexed = lexer::lex(&source).expect("a generated program should lex");
        let program = parser::parse(lexed, false).program;
        let shapes = (program.items.iter()).find_map(|item| match item {
            ast::Item::Function(f) if f.name.name.as_str() == "shapes" => {
                Some(&source[f.span.range()])
            }
            _ => None,
        });
        let Some(shapes) = shapes else {
            return calls > 0;
        };
        let conformed = program.items.iter().flat_map(|item| match item {
            ast::Item::Enum(e) => e.conforms.iter().collect::<Vec<_>>(),
            ast::Item::Extend(x) => x.interface.iter().collect(),
            _ => Vec::new(),
        });
        for interface in conformed {
            // The interface without its arguments.
            let written = interface.to_string();
            let name = written.split('<').next().unwrap_or_default();
            // The language interfaces are the prelude's, and the program declares none.
            if ["Display", "Eq", "Ord", "Error", "Convert"].contains(&name) {
                continue;
            }
            let requirements = program.items.iter().find_map(|item| match item {
                ast::Item::Interface(i) if i.name.name.as_str() == name => Some(&i.methods),
                _ => None,
            });
            for requirement in requirements.expect("a conformed interface should be declared") {
                let call = format!(".{}(", requirement.name.name);
                assert!(shapes.contains(&call), "{call} in {shapes}");
                calls += 1;
            }
        }
        calls > 0
    });
    assert!(
        calls > 0,
        "some seed's types should conform to an interface"
    );
}

/// A method that meets a requirement, as `Requirement::method` writes it:
/// `fn r<n>(self, ...) -> <result> { <value> }`, and for a `mut` parameter `p<k>` a first
/// statement `p<k> = <number>;`. A method with `mut self` has `self = <value>;` before that.
pub(crate) struct Method<'a> {
    pub(crate) name: &'a str,
    /// The type of the result, or `""` when the method has none.
    pub(crate) result: &'a str,
    /// What the method returns, without the write to its `mut` parameter.
    pub(crate) value: &'a str,
    /// The number that the method writes to its `mut` parameter, when it has one.
    pub(crate) written: Option<&'a str>,
}

impl Method<'_> {
    /// Whether the result is an `i64` or a `string`: a call prints it.
    pub(crate) fn prints(&self) -> bool {
        ["i64", "string"].contains(&self.result)
    }
}

/// The methods of `source` that meet a requirement, each with the number of its line.
pub(crate) fn methods(source: &str) -> Vec<(usize, Method<'_>)> {
    fn method(line: &str) -> Option<Method<'_>> {
        let (name, rest) = line.trim_start().strip_prefix("fn r")?.split_once('(')?;
        let (head, body) = rest.split_once(" {")?;
        let (params, result) = (head.split_once(") -> "))
            .unwrap_or_else(|| (head.strip_suffix(')').unwrap_or(head), ""));
        let named = !name.is_empty() && name.bytes().all(|b| b.is_ascii_digit());
        let body = body.trim_end_matches('}').trim();
        // A method that takes `mut self` writes it before anything else: `self = N.A; ...`.
        let (params, body) = match params.strip_prefix("mut self") {
            Some(rest) => (
                rest,
                body.strip_prefix("self = ").map_or(body, |after| {
                    after.split_once("; ").map_or("", |(_, rest)| rest)
                }),
            ),
            None => (params, body),
        };
        let param = params
            .split_once("mut ")
            .and_then(|(_, rest)| rest.split(':').next());
        let write = param.and_then(|param| body.strip_prefix(&format!("{param} = ")));
        let (written, value) = match write {
            Some(write) => {
                let (number, value) = write.split_once("; ").unwrap_or((write, ""));
                (Some(number), value)
            }
            None => (None, body),
        };
        named.then_some(Method {
            name,
            result,
            value,
            written,
        })
    }
    (source.lines().enumerate())
        .filter_map(|(at, line)| method(line).map(|method| (at, method)))
        .collect()
}

/// No two methods that meet a requirement return the same value in a program, for each of the
/// results `i64` and `string`, so a call that reaches the wrong method prints another line.
#[test]
fn generated_methods_should_return_values_that_no_other_method_returns() {
    let mut counts = [0, 0];
    search_seeds(SEEDS, |n| {
        let source = generate(&seed(n)).program;
        let mut values: [FxHashSet<&str>; 2] = Default::default();
        for (_, method) in methods(&source).iter().filter(|(_, m)| m.prints()) {
            let kind = usize::from(method.result == "string");
            assert!(
                values[kind].insert(method.value),
                "{} twice in {source}",
                method.value
            );
            counts[kind] += 1;
        }
        counts.iter().all(|&n| n > 0)
    });
    assert!(
        counts.iter().all(|&n| n > 0),
        "methods of {SEEDS} seeds: {counts:?}"
    );
}

/// The requirements of the interfaces of `source`: a line that starts with `fn r` and holds no
/// brace.
fn requirement_lines(source: &str) -> impl Iterator<Item = &str> {
    (source.lines().map(str::trim)).filter(|line| line.starts_with("fn r") && !line.contains('{'))
}

/// GIVEN the programs of the first seeds
/// WHEN the requirements of their interfaces are read
/// THEN some requirement has `mut p<n>: i64` first with a parameter after it, some has it after
/// another parameter, some has a result and some has none
#[test]
fn a_requirement_should_take_a_mut_parameter() {
    let mut seen = FxHashSet::default();
    search_seeds(SEEDS, |n| {
        for line in requirement_lines(&generate(&seed(n)).program) {
            let Some((before, after)) = line.split_once("mut p") else {
                continue;
            };
            let digits = after.bytes().take_while(u8::is_ascii_digit).count();
            let rest = after[digits..]
                .strip_prefix(": i64")
                .unwrap_or_else(|| panic!("`mut` should be on an `i64`: {line}"));
            let first = before.ends_with("(self, ") || before.ends_with("(mut self, ");
            if first && rest.starts_with(", ") {
                seen.insert("first, with a parameter after it");
            }
            if !first {
                seen.insert("after another parameter");
            }
            seen.insert(if line.contains(") -> ") {
                "with a result"
            } else {
                "with no result"
            });
        }
        seen.len() == 4
    });
    assert_eq!(seen.len(), 4, "{seen:?}");
}

/// The header of the item that holds line `at` of `source`: the last line up to it that starts at
/// the margin.
fn header_of(source: &str, at: usize) -> &str {
    (source.lines().take(at + 1))
        .filter(|line| !line.starts_with(' '))
        .last()
        .unwrap_or_default()
}

/// GIVEN the programs of the fixed seeds
/// WHEN the methods that meet a requirement are read
/// THEN some seed has a method with `mut p<n>: i64` and the first statement `p<n> = <number>` in
/// a declaration list, in an `extend` block and in a generic `extend<T: ..>` block; and no two
/// methods of one program write the same number, or a number that a method returns
#[test]
fn a_conformance_should_write_its_own_value_to_a_mut_parameter() {
    let mut seen = FxHashSet::default();
    search_seeds(SEEDS, |n| {
        let source = generate(&seed(n)).program;
        let mut numbers = FxHashSet::default();
        for (at, method) in methods(&source) {
            if method.result == "i64" {
                assert!(
                    numbers.insert(method.value),
                    "{} twice in {source}",
                    method.value
                );
            }
            let Some(number) = method.written else {
                continue;
            };
            assert!(
                number.bytes().all(|b| b.is_ascii_digit()),
                "{number} in {source}"
            );
            assert!(numbers.insert(number), "{number} twice in {source}");
            let header = header_of(&source, at);
            seen.insert(if header.starts_with("extend<T: ") {
                "generic extend"
            } else if header.starts_with("extend ") {
                "extend"
            } else {
                "declaration list"
            });
        }
        seen.len() == 3
    });
    assert_eq!(seen.len(), 3, "{seen:?}");
}

/// The text of the item of `source` that starts with `header` at the margin, up to the line `}`
/// that closes it.
pub(crate) fn item_text<'a>(source: &'a str, header: &str) -> Option<&'a str> {
    // A break put before `source` finds a header at its start too.
    let start = format!("\n{source}").find(&format!("\n{header}"))?;
    let rest = &source[start..];
    Some(&rest[..rest.find("\n}\n")? + 2])
}

/// Whether `text` holds, in order, `let mut m<n> = 0`, a call that passes `mut m<n>`, and
/// `print("@d<n> {m<n>}")`.
fn passes_a_place(text: &str) -> bool {
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    lines.iter().enumerate().any(|(at, line)| {
        let Some(n) = (line.strip_prefix("let mut m")).and_then(|l| l.strip_suffix(" = 0")) else {
            return false;
        };
        let (call, print) = (format!("mut m{n}"), format!("print(\"@d{n} {{m{n}}}\")"));
        let after = &lines[at + 1..];
        let called = after
            .iter()
            .position(|l| l.contains(&format!("{call})")) || l.contains(&format!("{call},")));
        called.is_some_and(|call_at| after[call_at + 1..].contains(&print.as_str()))
    })
}

/// GIVEN the programs of the first seeds
/// WHEN `shapes` and the generic functions `via<k>` are read
/// THEN some `shapes` and some `via<k>` has `let mut m<n> = 0`, a call that passes `mut m<n>`,
/// and then `print("@d<n> {m<n>}")`
#[test]
fn a_mut_requirement_should_be_called_with_a_place_and_printed() {
    let mut seen = FxHashSet::default();
    search_seeds(SEEDS, |n| {
        let source = generate(&seed(n)).program;
        if item_text(&source, "fn shapes()").is_some_and(passes_a_place) {
            seen.insert("shapes");
        }
        if (0..3).any(|k| item_text(&source, &format!("fn via{k}<")).is_some_and(passes_a_place)) {
            seen.insert("via");
        }
        seen.len() == 2
    });
    assert_eq!(seen.len(), 2, "{seen:?}");
}

/// GIVEN a program that the generator writes, whose `main` calls `shapes`
/// WHEN its declarations, `shapes` and its expected lines are read
/// THEN `Seen` has `put`, `any_put`, `any_fill` and `any_swap` are declared, `shapes` calls `put`
/// through an array element, through `??`, through `any_fill` and through `any_swap`, with a class
/// and an enum, and the expected lines end with the eight `any` lines in order, with the values 9,
/// 4, 12, 13, 15, 15, 17 and 17
#[test]
fn any_values_should_call_a_mut_requirement_through_any_and_generic_functions() {
    let g = (0..SEARCH_SEEDS)
        .map(|n| generate(&seed(n)))
        .find(|g| g.program.contains("    shapes()\n"))
        .expect("some seed's `main` should call `shapes`");
    for declaration in [
        "    fn put(self, mut n: i64)\n",
        "fn any_put(x: any Seen, mut n: i64) { x.put(mut n) }",
        "fn any_fill<S: Seen>(s: S, mut n: i64) { s.put(mut n) }",
        "fn any_swap<S: Seen>(mut s: S, u: S) -> i64 {\n    let _ = exchange(mut s, u)\n    s.seen()\n}",
    ] {
        assert!(
            g.program.contains(declaration),
            "{declaration} in {}",
            g.program
        );
    }
    let values = ["9", "4", "12", "13", "15", "15", "17", "17"];
    let at = g
        .expected
        .len()
        .checked_sub(values.len())
        .expect("`shapes` should print the `any` lines");
    let first: usize = g.expected[at]
        .strip_prefix("@d")
        .and_then(|rest| rest.split(' ').next())
        .and_then(|n| n.parse().ok())
        .expect("a marked line should start with `@d` and a number");
    for (i, (line, value)) in g.expected[at..].iter().zip(values).enumerate() {
        assert_eq!(*line, format!("@d{} {value}", first + i));
    }
    let d = |i: usize| first + i;
    let want = [
        "let mut put0 = 0".to_string(),
        "beams[1].put(mut put0)".to_string(),
        format!("print(\"@d{} {{put0}}\")", d(0)),
        "any_put(eye ?? any_make(), mut put0)".to_string(),
        format!("print(\"@d{} {{put0}}\")", d(1)),
        "any_fill(Beam.Wide(12), mut put0)".to_string(),
        format!("print(\"@d{} {{put0}}\")", d(2)),
        "any_fill(Eye(v: 13), mut put0)".to_string(),
        format!("print(\"@d{} {{put0}}\")", d(3)),
        "let mut swapped = Eye(v: 14)".to_string(),
        format!(
            "print(\"@d{} {{any_swap(mut swapped, Eye(v: 15))}}\")",
            d(4)
        ),
        format!("print(\"@d{} {{swapped.seen()}}\")", d(5)),
        "let mut wide = Beam.Wide(16)".to_string(),
        format!(
            "print(\"@d{} {{any_swap(mut wide, Beam.Wide(17))}}\")",
            d(6)
        ),
        format!("print(\"@d{} {{wide.seen()}}\")", d(7)),
    ];
    let shapes: Vec<&str> = item_text(&g.program, "fn shapes()")
        .expect("the program should hold `shapes`")
        .lines()
        .map(str::trim)
        .collect();
    assert!(
        shapes.windows(want.len()).any(|w| w == want),
        "{}",
        g.program
    );
}

/// The seeds between them write each kind of associated type: bounded by its interface, chosen as
/// `i64`, and chosen as a counted `string`.
#[test]
fn generated_associated_types_should_reach_every_kind() {
    let mut kinds = FxHashSet::default();
    search_seeds(SEEDS, |n| {
        for line in generate(&seed(n)).plain.lines().map(str::trim) {
            if line.starts_with("type A") {
                if line.contains(": I") {
                    kinds.insert("bounded");
                }
                if line.ends_with("= i64") {
                    kinds.insert("i64");
                }
                if line.ends_with("= string") {
                    kinds.insert("string");
                }
            }
        }
        kinds.len() == 3
    });
    assert_eq!(kinds.len(), 3, "{kinds:?}");
}

/// The walk marks a generic interface that a type conforms to more than once, a call that its
/// expected type picks and a bound with interface arguments, and only those.
#[test]
fn the_walk_should_mark_what_generic_interfaces_hold() {
    let decls = "interface Conv<T> {\n    fn convert(self) -> T\n}\ninterface Other<T> {\n    fn other(self) -> T\n}\nstruct A {}\nstruct B: Conv<i64> {\n    fn convert(self) -> i64 { 1 }\n}\n";
    let keys = [
        "reach: a generic interface has two conformances on one type",
        "reach: an expected type picks a conformance",
        "reach: a bound has interface arguments",
    ];
    let marked = |rest: &str| {
        let mut walk = Walk::default();
        walk.program(&format!("{decls}{rest}"));
        keys.map(|key| walk.seen.contains(key))
    };
    let int = "extend A: Conv<i64> {\n    fn convert(self) -> i64 { 1 }\n}\n";
    let string = "extend A: Conv<string> {\n    fn convert(self) -> string { \"s\" }\n}\n";
    let other = "extend A: Other<i64> {\n    fn other(self) -> i64 { 1 }\n}\n";
    // One conformance per interface, called, and a bound with an argument.
    assert_eq!(
        marked(&format!(
            "{int}{other}fn main() {{\n    let n: i64 = A().convert()\n}}\n"
        )),
        [false, false, false]
    );
    assert_eq!(
        marked(&format!(
            "{int}fn f<T: Conv<i64>>(x: T) {{}}\nfn main() {{}}\n"
        )),
        [false, false, true]
    );
    // Two conformances of one interface in blocks, and in a list and a block, and called.
    assert_eq!(
        marked(&format!("{int}{string}fn main() {{}}\n")),
        [true, false, false]
    );
    assert_eq!(
        marked(&format!(
            "{string}extend B: Conv<string> {{\n    fn convert(self) -> string {{ \"s\" }}\n}}\nfn main() {{}}\n"
        )),
        [true, false, false]
    );
    assert_eq!(
        marked(&format!(
            "{int}{string}fn main() {{\n    let n: string = A().convert()\n}}\n"
        )),
        [true, true, false]
    );
    // A call of the one conformance that the type has is picked by nothing.
    assert_eq!(
        marked(&format!(
            "{int}{string}fn main() {{\n    let n: i64 = B().convert()\n}}\n"
        )),
        [true, false, false]
    );
    // Two conformances with bounds, of which only one holds for the receiver: the expected type
    // picks nothing, however the conformances are counted.
    let conditional = "interface Flag {}\ninterface Rare {}\nstruct Box<T> {\n    _value: T\n}\nstruct Node: Flag {}\nextend<T: Flag> Box<T>: Conv<i64> {\n    fn convert(self) -> i64 { 1 }\n}\nextend<T: Rare> Box<T>: Conv<string> {\n    fn convert(self) -> string { \"s\" }\n}\n";
    assert_eq!(
        marked(&format!(
            "{conditional}fn main() {{\n    let n = Box(_value: Node()).convert()\n}}\n"
        )),
        [true, false, false]
    );
    // The method in the body of `B` wins, with an expected type or without.
    let own = "extend B: Conv<string> {\n    fn convert(self) -> string { \"s\" }\n}\n";
    for call in ["let n = B().convert()", "let n: i64 = B().convert()"] {
        assert_eq!(
            marked(&format!("{own}fn main() {{\n    {call}\n}}\n")),
            [true, false, false],
            "{call}"
        );
    }
}

/// An interface lists each interface it inherits once.
#[test]
fn generated_interfaces_should_inherit_each_interface_once() {
    let mut lists = 0;
    search_seeds(SEEDS, |n| {
        let source = generate(&seed(n)).plain;
        let lexed = lexer::lex(&source).expect("a generated program should lex");
        let program = parser::parse(lexed, false).program;
        for item in &program.items {
            let ast::Item::Interface(interface) = item else {
                continue;
            };
            let names: FxHashSet<String> =
                interface.inherits.iter().map(ToString::to_string).collect();
            assert_eq!(names.len(), interface.inherits.len(), "{source}");
            lists += usize::from(interface.inherits.len() > 1);
        }
        lists > 0
    });
    assert!(lists > 0, "no seed writes an interface that inherits two");
}

/// The walk marks an associated type with a bound, and a choice that is a `string`, a class or an
/// array, and only those.
#[test]
fn the_walk_should_mark_what_associated_types_hold() {
    let decls = "interface Plain {\n    type Item\n}\ninterface Bounded {\n    type Item: Plain\n}\nstruct K0 {}\nstruct R2<T> {\n    v: T\n}\nenum N1 {\n    A\n}\n";
    let keys = [
        "reach: an associated type has a bound",
        "reach: an associated type's choice is counted",
    ];
    let marked = |rest: &str| {
        let mut walk = Walk::default();
        walk.program(&format!("{decls}{rest}"));
        keys.map(|key| walk.seen.contains(key))
    };
    // A bound is in the interface; each choice is read where its class or enum conforms.
    assert_eq!(marked("fn main() {}\n"), [true, false]);
    // Without the bounded interface, no bound is marked.
    let plain = "interface Plain {\n    type Item\n}\nfn main() {}\n";
    let mut walk = Walk::default();
    walk.program(plain);
    assert!(!walk.seen.contains(keys[0]));
    for (choice, counted) in [
        ("string", true),
        ("K0", false),
        ("R2<i64>", false),
        ("[i64]", true),
        ("[string]", true),
        ("i64", false),
        ("N1", false),
        ("string?", false),
    ] {
        let rest = format!("struct C: Plain {{\n    type Item = {choice}\n}}\nfn main() {{}}\n");
        assert_eq!(marked(&rest)[1], counted, "{choice}");
        // The same choice in a block.
        let rest = format!(
            "struct D {{}}\nextend D: Plain {{\n    type Item = {choice}\n}}\nfn main() {{}}\n"
        );
        assert_eq!(marked(&rest)[1], counted, "{choice} in a block");
    }
    // The name of a type's kind, as the receiver rows write it.
    let item = Type::intern(TypeKind::Assoc(
        Type::I64,
        tir::InterfaceId(0),
        crate::types::TypeArgs::NONE,
        0,
    ));
    assert_eq!(kind_name(item), "Assoc");
}

/// The seeds between them write each type a requirement may name: the fixed ones, the interface's
/// parameter, its associated type, and a class or an enum of the program.
#[test]
fn generated_requirements_should_name_every_kind_of_type() {
    let mut kinds = FxHashSet::default();
    let wanted: [&str; 8] = [
        "i64",
        "string",
        "Self",
        "[Self]",
        "Self?",
        "T",
        "an associated type",
        "a class or an enum",
    ];
    search_seeds(SEEDS, |n| {
        for line in generate(&seed(n)).plain.lines().map(str::trim) {
            let Some(signature) = line.strip_prefix("fn r").filter(|_| !line.contains('{')) else {
                continue;
            };
            let (params, ret) = signature.split_once("-> ").unwrap_or((signature, ""));
            let params = params
                .split(", ")
                .skip(1)
                .filter_map(|p| p.split(": ").nth(1));
            for ty in params.chain([ret]).map(|ty| ty.trim_end_matches(')')) {
                let kind = match ty {
                    "" => continue,
                    "i64" | "string" | "Self" | "[Self]" | "Self?" | "T" => ty,
                    _ if ty.starts_with('A') => "an associated type",
                    _ => "a class or an enum",
                };
                kinds.insert(kind.to_string());
            }
        }
        wanted.iter().all(|kind| kinds.contains(*kind))
    });
    for kind in wanted {
        assert!(
            kinds.contains(kind),
            "no requirement names {kind}: {kinds:?}"
        );
    }
}

/// The seeds between them bound a type parameter by each language interface, and name a
/// conformance that the compiler writes, in a class and in an enum.
#[test]
fn generated_programs_should_name_each_language_interface() {
    let mut wanted = FxHashMap::from_iter([
        ("fn lang_eq<T: Eq>", false),
        ("fn lang_ord<T: Ord>", false),
        ("fn lang_display<T: Display>", false),
        ("fn lang_error<T: Error>", false),
        ("fn lang_convert<T: Convert<string>>", false),
        ("fn lang_pinned<T: Pinned>", false),
        ("lang_eq(N0.A)", false),
        ("fn to_string(self) -> string", false),
    ]);
    let (mut class, mut enumeration, mut error_enum) = (false, false, false);
    search_seeds(SEEDS, |n| {
        let text = generate(&seed(n)).plain;
        for (form, seen) in &mut wanted {
            *seen |= text.contains(form);
        }
        let lines = || text.lines();
        class |= lines().any(|l| l.starts_with("struct S") && l.contains(": Display {"));
        enumeration |= lines()
            .any(|l| l.starts_with("enum E") && (l.contains(": Eq") || l.contains(": Display")));
        error_enum |= lines().any(|l| {
            l.starts_with("enum E") && (l.contains(": Error {") || l.contains(", Error {"))
        });
        class && enumeration && error_enum && wanted.values().all(|seen| *seen)
    });
    for (form, seen) in wanted {
        assert!(seen, "no seed writes {form}");
    }
    assert!(class, "no seed lists Display after a class");
    assert!(enumeration, "no seed lists Eq or Display after an enum");
    assert!(error_enum, "no seed lists Error after an enum");
}

/// GIVEN the plain programs, with no fixed gap form, of the seeds `0..FUZZ_SEEDS`, which the
/// nightly reads and no others
/// WHEN each one is checked, instantiated and built to mir, in order
/// THEN some function of some program slices a whole array local in place, and the walk stops at
/// the first such seed. Pair removal gives this form when one block reads and drops the slice,
/// and the program uses the base again.
#[test]
fn generated_programs_should_slice_a_base_in_place() {
    use crate::mir::{Operand, Rvalue, Statement};
    let in_place = |stmt: &Statement, locals: &[crate::mir::Local]| {
        let Statement::Assign {
            value:
                Rvalue::Slice {
                    base: Operand::Read(place),
                    safe: false,
                    ..
                },
            ..
        } = stmt
        else {
            return false;
        };
        place.projections.is_empty()
            && matches!(locals[place.local.0].ty.kind(), TypeKind::Array(_))
    };
    let found = (0..FUZZ_SEEDS).any(|n| {
        let (program, diagnostics) = crate::front_end::checked(&generate(&seed(n)).plain);
        let program = program.unwrap_or_else(|| panic!("seed {n}: {diagnostics:?}"));
        let program = crate::mono::instantiate(program).unwrap_or_else(|f| panic!("{f:?}"));
        let mir = crate::mir::build(&program);
        (mir.functions.iter().filter(|function| !function.prelude)).any(|function| {
            (function.blocks.iter())
                .flat_map(|block| &block.stmts)
                .any(|stmt| in_place(stmt, &function.locals))
        })
    });
    assert!(
        found,
        "no program of the seeds 0..{FUZZ_SEEDS} slices an array local in place"
    );
}

/// The seeds between them write the enum `NestE`, whose payload is an associated type of its
/// parameter and whose conformance chooses the enum again, in the form `T.Item` and in the form
/// `T.Item?`. Each program that writes it builds a value two or more levels deep, compares it
/// with `==`, prints it and calls `nest_depth` on it.
#[test]
fn generated_programs_should_write_an_enum_with_an_associated_type_payload() {
    let (mut direct, mut optional, mut deepest) = (false, false, false);
    search_seeds(SEEDS, |n| {
        let text = generate(&seed(n)).plain;
        deepest |= text.contains("let v4: NestE<NestW<i64>> = NestE.A(v3)");
        if !text.contains("enum NestE<T: Nest>") {
            return direct && optional && deepest;
        }
        direct |= text.contains("    A(T.Item)\n");
        optional |= text.contains("    A(T.Item?)\n");
        for part in [
            "struct NestW<T>: Nest { type Item = NestE<NestW<T>> }",
            "print(nest())",
        ] {
            assert!(text.contains(part), "a program with NestE lacks {part}");
        }
        // The rest must be in `nest` itself, which ends at the first line that starts with `}`.
        let start = text
            .find("fn nest() -> i64 {")
            .expect("a program with NestE should have `nest`");
        let nest = &text[start
            ..start
                + text[start..]
                    .find("\n}")
                    .expect("`nest` should end with a closing brace")];
        let lines = || nest.lines();
        let v2 = "    let v2: NestE<NestW<i64>> = NestE.A(v1)";
        assert!(lines().any(|l| l == v2), "`nest` lacks {v2}");
        let printed = |l: &str| l.starts_with("    print(v") && !l.contains(" == ");
        assert!(lines().any(printed), "`nest` prints no value");
        let compared = |l: &str| l.starts_with("    print(v") && l.contains(" == v");
        assert!(lines().any(compared), "`nest` compares no values");
        let measured = |l: &str| l.starts_with("    nest_depth(v");
        assert!(lines().any(measured), "`nest` does not measure the value");
        direct && optional && deepest
    });
    assert!(direct, "no seed writes the payload T.Item");
    assert!(optional, "no seed writes the payload T.Item?");
    assert!(deepest, "no seed builds a value four levels deep");
}

/// The walk marks what the language interfaces add: a class or an enum that lists `Display` or
/// `Eq` with no method to meet it, a class that has a method `to_string`, and a bound that names
/// a language interface; and not a listing that a method meets.
#[test]
fn the_ast_walk_should_mark_the_language_interfaces() {
    let generated = "reach: a declaration names a generated conformance";
    let to_string = "reach: a struct gets `Display` through a `to_string` method";
    let bound = "reach: a bound names a language interface";
    for (src, key, marked) in [
        ("struct C: Display {}\n", generated, true),
        ("enum E: Eq {\n    A\n}\n", generated, true),
        ("struct C: Eq {}\n", generated, true),
        (
            "enum E: Eq {\n    A\n    fn eq(self, other: E) -> bool {}\n}\n",
            generated,
            false,
        ),
        (
            "struct C: Display {\n    fn to_string(self) {}\n}\n",
            generated,
            false,
        ),
        ("struct C: Named {}\n", generated, false),
        (
            "struct C {\n    fn to_string(self) {}\n}\n",
            to_string,
            true,
        ),
        ("struct C {\n    fn other(self) {}\n}\n", to_string, false),
        ("fn f<T: Ord>(x: T) {}\n", bound, true),
        ("fn f<T: Display>(x: T) {}\n", bound, true),
        ("fn f<T: Named>(x: T) {}\n", bound, false),
    ] {
        let parsed = parser::parse(lexer::lex(src).expect("the source should lex"), false);
        let mut walk = Walk::default();
        walk.ast(&parsed.program);
        assert_eq!(walk.seen.contains(key), marked, "{key} in {src}");
    }
}

/// A class lists `Display` in one case of three, with no method to meet it, and writes a method
/// `to_string` in another; an enum with no class in it lists `Eq`, and every other enum of
/// three lists `Display`. None of it takes a byte.
#[test]
fn declarations_should_name_the_conformances_the_compiler_writes() {
    let mut g = Gen::new(&[0; 64]);
    let mut classes = Vec::new();
    for _ in 0..5 {
        let before = g.w.out.program.len();
        g.class();
        classes.push(g.w.out.program[before..].to_string());
    }
    let headers: Vec<&str> = classes
        .iter()
        .map(|c| c.lines().next().unwrap_or(""))
        .collect();
    assert_eq!(
        headers,
        [
            "struct S0: Display {",
            "struct S1 {",
            "struct S2 {",
            "struct S3: Display {",
            "struct S4 {"
        ]
    );
    let to_string: Vec<bool> = (classes.iter())
        .map(|c| c.contains("    fn to_string(self) -> string { \"k\" }"))
        .collect();
    assert_eq!(to_string, [false, true, false, false, true]);
    let mut g = Gen::new(&[0; 64]);
    let mut headers = Vec::new();
    for _ in 0..6 {
        let before = g.w.out.program.len();
        g.enumeration();
        let text = &g.w.out.program[before..];
        headers.push(text.lines().next().unwrap_or("").to_string());
    }
    assert_eq!(
        headers,
        [
            "enum E0: Eq {",
            "enum E1: Display, Error {",
            "enum E2: Eq {",
            "enum E3: Error {",
            "enum E4: Eq {",
            "enum E5: Error {"
        ]
    );
}

/// A function that prints and compares one type parameter marks its key; one that does only one
/// of the two, or prints one parameter and compares another, does not.
#[test]
fn the_walk_should_mark_a_function_that_prints_and_compares_one_parameter() {
    let key = "reach: one function prints and compares a type parameter";
    for (function, marked) in [
        (
            "fn f<T: Display & Eq>(x: T) { print(x)\n    print(x == x) }",
            true,
        ),
        ("fn f<T: Display & Eq>(x: T) { print(x == x) }", false),
        ("fn f<T: Display & Eq>(x: T) { print(x) }", false),
        (
            "fn f<T: Display, U: Eq>(x: T, y: U) { print(x)\n    print(y == y) }\nfn g() { f(1, 2) }",
            false,
        ),
        // The same `T` in two functions: each function starts with nothing printed or compared.
        (
            "fn f<T: Display>(x: T) { print(x) }\nfn g<T: Eq>(x: T) { print(x == x) }",
            false,
        ),
    ] {
        let mut walk = Walk::default();
        walk.program(&format!("{function}\nfn main() {{ print(1) }}"));
        assert_eq!(walk.seen.contains(key), marked, "{key} in {function}");
    }
}

/// The keys of the operators: one on a bounded type parameter (but not `x == None`, which needs
/// no bound), one that calls a written `eq` or `less`, and the two that the built mir shows, for
/// an `==` on a compound value that may run a written method and one that cannot.
#[test]
fn the_walk_should_mark_the_operator_keys() {
    const RANKED: &str = "struct Ranked: Eq, Ord {\n    r: i64\n    fn eq(self, other: Self) -> bool { self.r == other.r }\n    fn less(self, other: Self) -> bool { self.r < other.r }\n}\n";
    let bounded = "reach: an operator runs on a bounded type parameter";
    let written = "reach: an operator calls a written `eq` or `less`";
    let inside = "reach: an `==` or `print` runs a written method inside a value";
    let plain = "reach: an `==` or `print` on a compound value runs no written method";
    for (body, expected) in [
        (
            "fn f<T: Eq>(x: T) -> bool { x == x }\nfn main() { print(f(1)) }",
            vec![bounded],
        ),
        (
            "fn f<T: Ord>(x: T) -> bool { x < x }\nfn main() { print(f(1)) }",
            vec![bounded],
        ),
        (
            "fn f<T: Eq>(xs: [T], x: T) -> bool { xs.contains(x) }\nfn main() { print(f([[1]], [1])) }",
            vec![bounded, plain],
        ),
        (
            "fn f<T>(x: T?) -> bool { x == None }\nfn main() { print(f(1)) }",
            vec![plain],
        ),
        (
            "fn main() {\n    let a = Ranked(r: 1)\n    let b = Ranked(r: 2)\n    print(a == b)\n}",
            vec![written],
        ),
        (
            "fn main() {\n    let a = Ranked(r: 1)\n    let b = Ranked(r: 2)\n    print(a < b)\n}",
            vec![written],
        ),
        (
            "fn main() {\n    let a = [Ranked(r: 1)]\n    let b = [Ranked(r: 2)]\n    print(a == b)\n}",
            vec![inside],
        ),
        (
            "fn main() {\n    let a = [[Ranked(r: 1)]]\n    print(a.contains([Ranked(r: 1)]))\n}",
            vec![inside],
        ),
        // The `==` in `contains<Ranked>` is a call of the written `eq`: no `Equal` carries a flag.
        (
            "fn main() {\n    let a = [Ranked(r: 1)]\n    print(a.contains(Ranked(r: 1)))\n}",
            vec![],
        ),
        (
            "fn main() {\n    let a = [1]\n    let b = [2]\n    print(a == b)\n}",
            vec![plain],
        ),
        ("fn main() {\n    print(1 == 2)\n}", vec![]),
    ] {
        let mut walk = Walk::default();
        walk.program(&format!("{RANKED}{body}"));
        for key in [bounded, written, inside, plain] {
            assert_eq!(
                walk.seen.contains(key),
                expected.contains(&key),
                "{key} in {body}"
            );
        }
    }
}

/// The walk marks a `?.` push after a field, a `?.` push after an index, and an assignment
/// through `?.`, and no other push or assignment.
#[test]
fn the_walk_should_mark_the_keys_of_a_chain_through_an_optional() {
    let index = "reach: `?.push` follows an index";
    let assign = "reach: an assignment goes through `?.`";
    for (body, expected) in [
        (
            "struct K { _o: [i64]? }
fn main() {
    let mut c = K(_o: [1])
    c._o?.push(2)
}",
            vec![],
        ),
        (
            "struct K { _o: [i64]? }
fn main() {
    let mut c: K? = K(_o: [1])
    c?._o?.push(2)
}",
            vec![],
        ),
        (
            "fn main() {
    let mut v: [[i64]?] = [[1], None]
    v[0]?.push(2)
}",
            vec![index],
        ),
        (
            "struct K { _g: i64 }
fn main() {
    let mut c: K? = K(_g: 1)
    c?._g = 2
}",
            vec![assign],
        ),
        (
            "struct K { _g: i64 }
fn main() {
    let mut c: K? = K(_g: 1)
    c?._g += 2
}",
            vec![assign],
        ),
        (
            "struct K { _g: [i64] }
fn main() {
    let mut c = K(_g: [1])
    c._g.push(2)
    c._g = [3]
}",
            vec![],
        ),
        (
            "fn main() {
    let mut v: [i64]? = [1]
    v?.push(2)
}",
            vec![],
        ),
    ] {
        let mut walk = Walk::default();
        walk.program(body);
        for key in [index, assign] {
            assert_eq!(
                walk.seen.contains(key),
                expected.contains(&key),
                "{key} in {body}"
            );
        }
    }
}

// One program in eight leaves with `let ... else`. With a broken bound, the first seed that
// writes an `if` at it is seed 14, so 256 seeds is over 10 times that.
#[test]
fn a_leaving_if_should_nest_no_deeper_than_the_block_bound() {
    let mut deepest = None;
    search_seeds(256, |n| {
        deepest = deepest.max(Some(generate(&seed(n)).leaving_if_depth));
        deepest == Some(MAX_BLOCKS - 1)
    });
    assert_eq!(deepest, Some(MAX_BLOCKS - 1));
}

/// GIVEN the generated programs of the seeds
/// WHEN the generator records the lengths of their `mut` parameters
/// THEN `Generated::mut_lens` holds, for some parameter, a length below `MAX_MUT_LEN`, and for no
///   parameter more than `MAX_MUT_LEN`: it records the length that `Adds::len` drew, and not the
///   most that a callee asks for
#[test]
fn generated_mut_lens_should_record_the_length_of_a_mut_parameter() {
    let mut lens: Vec<u64> = Vec::new();
    search_seeds(SEEDS, |n| {
        lens.extend(generate(&seed(n)).mut_lens.into_iter().map(|(_, len)| len));
        lens.iter().any(|&len| len < MAX_MUT_LEN)
    });
    assert!(lens.iter().any(|&len| len < MAX_MUT_LEN), "{lens:?}");
    assert!(lens.iter().all(|&len| len <= MAX_MUT_LEN), "{lens:?}");
}

/// Whether `c` may be in a name.
fn is_name_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The places that `line` passes after `mut `, as an argument: a name, with fields and indices.
fn mut_arguments(line: &str) -> Vec<&str> {
    (line.match_indices("mut "))
        .filter_map(|(at, _)| {
            if line[..at].chars().next_back().is_some_and(is_name_char) {
                return None;
            }
            let rest = &line[at + 4..];
            let end = rest
                .find(|c: char| !is_name_char(c) && !".[]".contains(c))
                .unwrap_or(rest.len());
            rest[end..].starts_with([',', ')']).then_some(&rest[..end])
        })
        .collect()
}

/// The name of the method that the line `line` declares, `m<n>`, when it takes `mut v<n>`
/// after `depth`.
fn mut_method_name(line: &str) -> Option<&str> {
    let (name, params) = line.strip_prefix("fn ")?.split_once("(self, depth: i64")?;
    let digits = name.strip_prefix('m').filter(|d| !d.is_empty())?;
    (digits.bytes().all(|b| b.is_ascii_digit()) && params.contains(", mut v")).then_some(name)
}

/// GIVEN the programs of the first seeds
/// WHEN the plain `extend K<n> {` blocks and the lines outside them are read
/// THEN some seed has a block with `fn m<k>(self, depth: i64, ` and `mut v<j>: ` in its
/// parameters, and a line outside the block calls `.m<k>(` with a `mut ` argument
#[test]
fn a_mut_method_should_be_declared_in_an_extension_and_called_with_a_place() {
    let seen = search_seeds(SEEDS, |n| {
        let source = generate(&seed(n)).program;
        (source.lines())
            .filter(|l| l.starts_with("extend S") && l.ends_with(" {") && !l.contains(['<', ':']))
            .any(|header| {
                let Some(block) = item_text(&source, header) else {
                    return false;
                };
                let outside = source.replacen(block, "", 1);
                (block.lines().map(str::trim_start))
                    .filter_map(mut_method_name)
                    .any(|name| {
                        (outside.lines()).any(|line| {
                            line.contains(&format!(".{name}(")) && !mut_arguments(line).is_empty()
                        })
                    })
            })
    });
    assert!(
        seen,
        "no `mut` method in an `extend` block is called with a place"
    );
}

/// GIVEN the programs of the first seeds
/// WHEN a function or a method takes `mut v<n>: [` and its body is read
/// THEN some seed passes an element of it, `mut v<n>[`, to a `mut` call
#[test]
fn a_mut_call_should_pass_an_element_of_a_mut_parameter() {
    let seen = search_seeds(SEEDS, |n| {
        let source = generate(&seed(n)).program;
        (source.lines().map(str::trim_start))
            .filter(|line| line.starts_with("fn "))
            .flat_map(|line| line.split("mut v").skip(1))
            .filter_map(|param| {
                let (name, ty) = param.split_once(": ")?;
                ty.starts_with('[').then(|| format!("mut v{name}["))
            })
            .any(|element| source.contains(&element))
    });
    assert!(seen, "no `mut` call passes an element of a `mut` parameter");
}

/// Seeds 203, 4534 and 5974 once wrote a `loop` value under a later branch of an untyped `if`
/// whose `break None` had no type (E0050; #363, #425). Seed 5974 also gave E0048 around the loop.
#[test]
fn the_programs_of_seeds_203_4534_and_5974_should_check_clean() {
    for n in [203, 4534, 5974] {
        checked(&generate(&seed(n)).program);
    }
}

/// The pin covers the bytes and the order of all 128 fuzz seeds: FNV-1a 64 over `seed(0)`, then
/// `seed(1)`, up to `seed(127)`. `scripts/fuzz_seeds.py` copies `seed`. The test
/// `scripts/test_fuzz_seeds.py` holds both files to this one value. A change to the rule in one
/// place fails a test until the other follows.
#[test]
fn fuzz_seeds_should_match_the_pinned_values() {
    assert_eq!(FUZZ_SEEDS, 128);
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for n in 0..FUZZ_SEEDS {
        let bytes = seed(n);
        assert_eq!(bytes.len(), 4096, "the length of seed {n}");
        for byte in bytes {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    assert_eq!(hash, 0x20e3_12f6_e6ae_c322);
}

fn block_pushes(block: &ast::Block, target: &str) -> bool {
    block.stmts.iter().any(|stmt| match &stmt.kind {
        ast::StmtKind::Expr(expr) => expr_pushes(expr, target),
        _ => false,
    })
}

fn expr_pushes(expr: &ast::Expr, target: &str) -> bool {
    match &expr.kind {
        ast::ExprKind::MethodCall {
            receiver, method, ..
        } => {
            matches!(&receiver.kind, ast::ExprKind::Name(n) if n.as_str() == target)
                && method.name.as_str() == "push"
        }
        ast::ExprKind::Block(b) => block_pushes(b, target),
        _ => false,
    }
}

fn block_indexes_method(block: &ast::Block, target: &str) -> bool {
    block.stmts.iter().any(|stmt| match &stmt.kind {
        ast::StmtKind::Expr(expr) => expr_indexes_method(expr, target),
        _ => false,
    })
}

fn expr_indexes_method(expr: &ast::Expr, target: &str) -> bool {
    match &expr.kind {
        ast::ExprKind::MethodCall { receiver, .. } => {
            matches!(
                &receiver.kind,
                ast::ExprKind::Index { base, .. }
                    if matches!(&base.kind, ast::ExprKind::Name(n) if n.as_str() == target)
            )
        }
        ast::ExprKind::Block(b) => block_indexes_method(b, target),
        _ => false,
    }
}

fn pattern_has_literal(pattern: &ast::Pattern) -> bool {
    match &pattern.kind {
        ast::PatternKind::Literal(_) => true,
        ast::PatternKind::Variant { fields, .. } | ast::PatternKind::Or(fields) => {
            fields.iter().any(pattern_has_literal)
        }
        ast::PatternKind::Wild
        | ast::PatternKind::Name(_)
        | ast::PatternKind::None
        | ast::PatternKind::Range { .. } => false,
    }
}

fn pattern_has_qualified_variant(pattern: &ast::Pattern) -> bool {
    match &pattern.kind {
        ast::PatternKind::Variant {
            qualifier, fields, ..
        } => qualifier.is_some() || fields.iter().any(pattern_has_qualified_variant),
        ast::PatternKind::Or(fields) => fields.iter().any(pattern_has_qualified_variant),
        ast::PatternKind::Wild
        | ast::PatternKind::Name(_)
        | ast::PatternKind::None
        | ast::PatternKind::Literal(_)
        | ast::PatternKind::Range { .. } => false,
    }
}

#[test]
fn open_let_joins_should_parse_swap_and_reach_open_let_gap_rules() {
    let mut walk = Walk::default();
    for n in 0..FUZZ_SEEDS {
        let program = super::generate_open_lets(&seed(n));
        let lexed = lexer::lex(&program).expect("open_let sample should lex");
        let parsed = parser::parse(lexed, false);
        assert!(
            parsed.checkable
                && parsed
                    .diagnostics
                    .iter()
                    .all(|d| d.severity() != Severity::Error),
            "open_let sample for seed {n} failed to parse cleanly:\n{program}"
        );
        if let Some(swapped) = super::swap::swap_joins(&program) {
            let lexed = lexer::lex(&swapped).expect("swapped open_let sample should lex");
            let parsed_swapped = parser::parse(lexed, false);
            assert!(
                parsed_swapped.checkable
                    && parsed_swapped
                        .diagnostics
                        .iter()
                        .all(|d| d.severity() != Severity::Error),
                "swapped open_let sample for seed {n} failed to parse:\n{swapped}"
            );
        }
        walk.source.clone_from(&program);
        walk.open_lets.clear();
        walk.open_ints.clear();
        walk.unsettled_open_arrays.clear();
        walk.open_field_lets.clear();
        walk.open_enum_lets.clear();
        walk.ast(&parsed.program);
    }
    let open_ast_rules = [
        OPEN_NONE_LET,
        OPEN_ARRAY_LET,
        OPEN_JOIN_IF,
        OPEN_JOIN_MATCH,
        OPEN_JOIN_ARRAY,
        OPEN_JOIN_BREAK,
        OPEN_JOIN_COALESCE,
        OPEN_JOIN_BINARY,
        OPEN_JOIN_CALL,
        OPEN_DEPENDENT_IF,
        OPEN_WRITE_ASSIGN,
        OPEN_WRITE_ELEMENT,
        OPEN_WRITE_PUSH,
        OPEN_WRITE_FIELD,
        OPEN_MATCH_LITERAL,
        OPEN_MATCH_VARIANT,
        OPEN_MATCH_OR,
        OPEN_MUT_ARG,
        OPEN_RECEIVER_LEN,
        OPEN_RECEIVER_CONTAINS,
        OPEN_TO_ANY,
    ];
    let missing: Vec<&str> = open_ast_rules
        .into_iter()
        .filter(|key| !walk.seen.contains(*key))
        .collect();
    assert!(
        missing.is_empty(),
        "open_let samples across 0..{FUZZ_SEEDS} missed open_let gap rules: {missing:#?}"
    );
}

#[test]
fn open_let_dependent_if_should_emit_push_before_index() {
    let mut seen = 0usize;
    for n in 0..FUZZ_SEEDS {
        let program = super::generate_open_lets(&seed(n));
        let lexed = lexer::lex(&program).expect("open_let sample should lex");
        let parsed = parser::parse(lexed, false);
        for item in &parsed.program.items {
            let ast::Item::Function(func) = item else {
                continue;
            };
            let mut open_arrays: Vec<String> = Vec::new();
            for stmt in &func.body.stmts {
                let ast::StmtKind::Let { name, ty, init, .. } = &stmt.kind else {
                    continue;
                };
                if ty.is_none()
                    && matches!(&init.kind, ast::ExprKind::ArrayLit(elems) if elems.is_empty())
                {
                    open_arrays.push(name.name.as_str().to_string());
                }
                if let ast::ExprKind::If {
                    then_block,
                    else_block: Some(else_block),
                    ..
                } = &init.kind
                {
                    for local in &open_arrays {
                        assert!(
                            !(block_indexes_method(then_block, local)
                                && block_pushes(else_block, local)),
                            "seed {n} emitted index before push for `{local}`:\n{program}"
                        );
                        if block_pushes(then_block, local)
                            && block_indexes_method(else_block, local)
                        {
                            seen += 1;
                        }
                    }
                }
            }
        }
    }
    assert!(
        seen > 0,
        "expected at least one dependent `if` across 0..{FUZZ_SEEDS}"
    );
}

fn type_names_any_param(ty: &ast::TypeExpr, params: &[ast::TypeParam]) -> bool {
    match &ty.kind {
        ast::TypeKind::Name(n) => params.iter().any(|p| p.name.name == *n),
        ast::TypeKind::Applied(applied) => applied
            .args
            .iter()
            .any(|arg| type_names_any_param(arg, params)),
        ast::TypeKind::Array(inner) | ast::TypeKind::Any(inner) => {
            type_names_any_param(inner, params)
        }
        ast::TypeKind::Member { base, .. } => type_names_any_param(base, params),
        ast::TypeKind::Result { ok, errs } => {
            type_names_any_param(ok, params)
                || errs
                    .iter()
                    .any(|(err, _)| type_names_any_param(err, params))
        }
        ast::TypeKind::Function {
            params: fn_params,
            ret,
        } => {
            fn_params
                .iter()
                .any(|param| type_names_any_param(&param.ty, params))
                || type_names_any_param(ret, params)
        }
        ast::TypeKind::SelfType => false,
    }
}

fn generic_param_fields(program: &ast::Program) -> FxHashMap<String, Vec<(usize, String)>> {
    let mut map = FxHashMap::default();
    for item in &program.items {
        let (name, type_params, members) = match item {
            ast::Item::Struct(s) if !s.type_params.is_empty() => {
                (s.name.name.as_str(), &s.type_params, &s.members)
            }
            ast::Item::Function(_)
            | ast::Item::Struct(_)
            | ast::Item::Enum(_)
            | ast::Item::Const(_)
            | ast::Item::Alias(_)
            | ast::Item::Interface(_)
            | ast::Item::Extend(_) => continue,
        };
        let mut fields = Vec::new();
        let mut field_idx = 0usize;
        for member in members {
            if let ast::Member::Field(field) = member {
                if type_names_any_param(&field.ty, type_params) {
                    fields.push((field_idx, field.name.name.as_str().to_string()));
                }
                field_idx += 1;
            }
        }
        map.insert(name.to_string(), fields);
    }
    map
}

fn is_open_field_value(expr: &ast::Expr) -> bool {
    matches!(
        expr.kind,
        ast::ExprKind::NoneLit | ast::ExprKind::Int { .. }
    ) || matches!(&expr.kind, ast::ExprKind::ArrayLit(es) if es.is_empty())
        || matches!(
            &expr.kind,
            ast::ExprKind::Field { base, name, .. }
                if enum_name(base) == Some("Option") && name.name.as_str() == "None"
        )
}

#[test]
fn open_let_coverage_keys_should_reject_non_matching_shapes() {
    let walk_marks = |source: &str, key: &str| {
        let lexed = lexer::lex(source).expect("sample should lex");
        let parsed = parser::parse(lexed, false);
        assert!(parsed.checkable, "sample should parse:\n{source}");
        let mut walk = Walk {
            source: source.to_string(),
            ..Walk::default()
        };
        walk.ast(&parsed.program);
        walk.seen.contains(key)
    };

    assert!(
        !walk_marks(
            "struct P {\n    n: i64\n}\nfn main() {\n    let mut p = P(n: 1)\n    p.n = 2\n}\n",
            OPEN_WRITE_FIELD,
        ),
        "non-generic struct field write should not mark OPEN_WRITE_FIELD"
    );
    assert!(
        !walk_marks(
            "struct Box<T> {\n    n: i64\n    v: T\n}\nfn main() {\n    let mut b = Box(n: 1, v: \"a\")\n    b.n = 2\n}\n",
            OPEN_WRITE_FIELD,
        ),
        "plain field on generic struct should not mark OPEN_WRITE_FIELD"
    );
    assert!(
        walk_marks(
            "struct Box<T> {\n    v: T?\n}\nfn main() {\n    let mut b = Box(v: None)\n    b.v = Some(1)\n}\n",
            OPEN_WRITE_FIELD,
        ),
        "generic open field write should mark OPEN_WRITE_FIELD"
    );
    assert!(
        !walk_marks(
            "fn main() {\n    let n = 1\n    let _: any Eq = n\n}\n",
            OPEN_TO_ANY,
        ),
        "any Eq should not mark OPEN_TO_ANY"
    );
    assert!(
        walk_marks(
            "fn main() {\n    let n = 1\n    let _: any Display = n\n}\n",
            OPEN_TO_ANY,
        ),
        "any Display should mark OPEN_TO_ANY"
    );
    assert!(
        !walk_marks(
            "fn main() {\n    let mut v = []\n    v.push(1)\n    let _ = v.len()\n}\n",
            OPEN_RECEIVER_LEN,
        ),
        "len after push should not mark OPEN_RECEIVER_LEN"
    );
    assert!(
        walk_marks(
            "fn main() {\n    let v = []\n    let _ = v.len()\n    let _: [i64] = v\n}\n",
            OPEN_RECEIVER_LEN,
        ),
        "len before settling should mark OPEN_RECEIVER_LEN"
    );
}

#[test]
fn any_mut_self_coverage_keys_should_reject_bound_and_unshared_cases() {
    const ANY_CALL: &str = "reach: a `mut self` call through `any`";
    const SHARED_CALL: &str = "reach: a shared `any` value takes a `mut self` call";
    const BOUND_CALL: &str = "reach: a `mut self` call through a bound";
    let header = "interface K {\n    fn step(mut self)\n    fn value(self) -> i64\n}\n\
                  struct S: K {\n    n: i64\n    fn step(mut self) { self.n += 1 }\n\
                  fn value(self) -> i64 { self.n }\n}\n";
    let cases = [
        (
            "unshared",
            "fn main() {\n    let mut a: any K = S(n: 0)\n    a.step()\n    print(a.value())\n}\n",
            false,
        ),
        (
            "dead original",
            "fn main() {\n    let a: any K = S(n: 0)\n    let mut b = a\n    b.step()\n    print(b.value())\n}\n",
            false,
        ),
        (
            "reassigned copy",
            "fn main() {\n    let a: any K = S(n: 0)\n    let mut b = a\n    b = S(n: 5)\n    b.step()\n    print(a.value() + b.value())\n}\n",
            false,
        ),
        (
            "reassigned original",
            "fn main() {\n    let mut a: any K = S(n: 0)\n    let mut b = a\n    a = S(n: 5)\n    b.step()\n    print(a.value() + b.value())\n}\n",
            false,
        ),
        (
            "assigned before copy",
            "fn main() {\n    let mut a: any K = S(n: 0)\n    a = S(n: 1)\n    let mut b = a\n    b.step()\n    print(a.value() + b.value())\n}\n",
            true,
        ),
        (
            "assigned after call",
            "fn main() {\n    let a: any K = S(n: 0)\n    let mut b = a\n    b.step()\n    b = S(n: 5)\n    print(a.value() + b.value())\n}\n",
            true,
        ),
        (
            "shared copy",
            "fn main() {\n    let a: any K = S(n: 0)\n    let mut b = a\n    b.step()\n    print(a.value() + b.value())\n}\n",
            true,
        ),
    ];
    for (name, body, want_shared) in cases {
        let mut walk = Walk::default();
        walk.program(&format!("{header}{body}"));
        assert!(walk.seen.contains(ANY_CALL), "{name}: should mark ANY_CALL");
        assert!(
            !walk.seen.contains(BOUND_CALL),
            "{name}: should not mark BOUND_CALL for an `any` call"
        );
        assert_eq!(
            walk.seen.contains(SHARED_CALL),
            want_shared,
            "{name}: SHARED_CALL mismatch"
        );
    }
}

#[test]
fn coverage_should_track_each_active_number_type_independently() {
    let keys = universe();
    for num in NumberType::ACTIVE {
        let key = match num {
            NumberType::Int(int) => {
                let name = int.name();
                assert!(
                    keys.contains(&format!("{name}.min"))
                        && keys.contains(&format!("{name}.max"))
                        && keys.contains(&format!("typed literal {name}"))
                        && keys.contains(&format!("wrapping conversion {name}")),
                    "missing coverage keys for `{name}`"
                );
                format!("types::TypeKind::Int({name})")
            }
            NumberType::Float(FloatType::F32) => {
                assert!(
                    keys.contains("typed literal f32"),
                    "missing coverage key `typed literal f32`"
                );
                "types::TypeKind::Float(f32)".to_string()
            }
            NumberType::Float(FloatType::F64) => "types::TypeKind::Float(f64)".to_string(),
        };
        assert!(keys.contains(&key), "missing coverage feature `{key}`");
    }
    let source = "fn main() {\n    let x = 1\n    let y: i16 = 2\n    let z = i8(wrapping: y)\n    let w = i8(3)\n    print(x)\n    print(z)\n    print(w)\n    print(i8.min)\n}\n";
    let (ast, tir) = checked(source);
    let mut walk = Walk {
        source: source.to_string(),
        ..Walk::default()
    };
    walk.ast(&ast);
    walk.tir(&tir);
    assert!(
        walk.seen.contains("types::TypeKind::Int(i64)"),
        "expected i64 coverage key"
    );
    assert!(
        walk.seen.contains("wrapping conversion i8"),
        "expected wrapping conversion i8 key"
    );
    assert!(
        walk.seen
            .contains("tir::ExprKind::Convert wrapping from I16 to I8"),
        "expected wrapping convert I16 to I8 key"
    );
    assert!(
        !walk.seen.contains("tir::ExprKind::Convert from I16 to I8"),
        "wrapping conversion should not mark direct convert key"
    );
    assert!(
        walk.seen.contains("typed literal i8"),
        "expected typed literal i8 key"
    );
    assert!(walk.seen.contains("i8.min"), "expected i8.min key");
    assert!(!walk.seen.contains("i8.max"), "unexpected i8.max key");
    assert!(
        !walk.seen.contains("types::TypeKind::Int(u8)"),
        "unexpected u8 coverage key"
    );
    assert!(
        !walk.seen.contains("types::TypeKind::Float(f64)"),
        "unexpected f64 coverage key"
    );
}
