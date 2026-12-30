//! Item, declaration, method, and recovery parser tests.

use super::*;
use crate::ast::{Broken, BrokenKind, Item, MutSelf, ParamMode};
use crate::diagnostic::explanations::{apply_fix, fix_edits};
use crate::diagnostic::{Code, Diagnostic};
use crate::lexer::lex;
use crate::source::line_col;

#[test]
fn function_with_let_should_parse() {
    assert_eq!(
        program("fn main() {\n    let x = 1\n}"),
        "(fn main () unit (block (let x 1)))"
    );
}

#[test]
fn params_and_return_type_should_parse() {
    assert_eq!(
        program("fn f(a: i64, b: bool) -> i64 { a }"),
        "(fn f ((a i64) (b bool)) i64 (block a))"
    );
}

/// Each "expected X" error at the token found instead. The first four name a place in the
/// grammar and the last three the token itself; the `E0011-expected-*` fixtures pin each text.
#[test]
fn expectation_errors_should_sit_on_the_token_found() {
    for (src, line, col) in [
        ("fn f(a: ) {}", 1, 9),
        ("fn main() {\n    print([1].0)\n}", 2, 15),
        ("fn f(a) {}", 1, 7),
        ("fn main() {\n    for i 0..3 {\n    }\n}", 2, 11),
        ("fn f {}", 1, 6),
    ] {
        assert_eq!(parse_err(src), (Code::Expected, line, col), "{src}");
    }
}

#[test]
fn function_span_should_cover_header_and_body() {
    assert_eq!(first_fn("fn main() {\n}\n").span, Span::new(0, 13));
}

#[test]
fn unexpected_eof_should_be_reported() {
    let src = "fn\n";
    assert_eq!(parse_err(src), (Code::Expected, 1, 3));
}

#[test]
fn top_level_statement_should_be_rejected() {
    assert_eq!(parse_err("let x = 1"), (Code::Expected, 1, 1));
}

#[test]
fn underscore_names_should_report_errors() {
    for (src, code, line, col) in [
        (
            "fn main() {\n    let mut _ = 1\n}",
            Code::MutOnUnderscore,
            2,
            13,
        ),
        ("fn main() {\n    print(_)\n}", Code::UnderscoreValue, 2, 11),
        ("fn main() {\n    _ = f()\n}", Code::UnderscoreValue, 2, 5),
        ("fn main() {\n    _ += 1\n}", Code::UnderscoreValue, 2, 5),
        ("fn _() {}", Code::UnderscoreName, 1, 4),
    ] {
        assert_eq!(parse_err(src), (code, line, col), "{src}");
    }
    assert_eq!(parsed("fn f(_: i64) {}").diagnostics, Vec::new());
    assert_eq!(
        parsed("fn f(a: i64, _: i64, _: i64) {}").diagnostics,
        Vec::new()
    );
}

#[test]
fn const_items_should_parse() {
    for (src, want) in [
        ("const A = 1", "(const A 1)"),
        ("const B: u8 = 240", "(const B u8 240)"),
        // A constant is one line, so a `}` in its value does not end it.
        (
            "const C = if true { 1 } else { 2 }",
            "(const C (if true (block 1) (block 2)))",
        ),
        // A name as the last token is no loop label: no `:` and loop keyword follow it.
        ("const D = C", "(const D C)"),
    ] {
        assert_eq!(program(src), want, "{src}");
    }
    for (src, code, line, col) in [
        ("fn f() { const C = 1 }", Code::ConstInFunction, 1, 10),
        (
            "fn f() {\n    const C: u8 = 1\n}",
            Code::ConstInFunction,
            2,
            5,
        ),
        ("const _ = 1", Code::UnderscoreName, 1, 7),
        ("const A = 1 2", Code::Expected, 1, 13),
        ("const A 1", Code::Expected, 1, 9),
        // A `const` statement that fails to parse as `let` or to end its line reports that error
        // first. The fix to `let` is offered only when it parses.
        ("fn f() { const C }", Code::Expected, 1, 18),
        ("fn f() { const C = 1 2 }", Code::Expected, 1, 22),
    ] {
        assert_eq!(parse_err(src), (code, line, col), "{src}");
    }
}

#[test]
fn alias_items_should_parse_to_alias_items() {
    for (src, want) in [
        ("type Grid = [[char?]]", "(type Grid [[char?]])"),
        ("type Pairs<T> = [[T]]", "(type Pairs<T> [[T]])"),
        ("type M<K, V> = [K]", "(type M<K, V> [K])"),
        // A trailing comma ends the list, as it does for a function.
        ("type M<K, V,> = [K]", "(type M<K, V> [K])"),
        // An alias is one line, so the item after it starts on the next.
        (
            "type A = i64\nfn main() {}",
            "(type A i64)\n(fn main () unit (block))",
        ),
        // An alias may name itself or the type that follows: the checker reports cycles.
        ("type A = A?", "(type A A?)"),
    ] {
        assert_eq!(program(src), want, "{src}");
    }
    for (src, code, line, col) in [
        // An alias's parameters take no bounds.
        ("type S<T: Ord> = [T]", Code::Expected, 1, 9),
        ("type A", Code::Expected, 1, 7),
        ("type A =", Code::Expected, 1, 9),
        ("type A = i64 x", Code::Expected, 1, 14),
        ("type A<> = i64", Code::Expected, 1, 8),
        ("type _ = i64", Code::UnderscoreName, 1, 6),
        ("type A<_> = i64", Code::UnderscoreName, 1, 8),
        // An alias is an item, so a function body has none.
        ("fn f() { type A = i64 }", Code::Expected, 1, 10),
    ] {
        assert_eq!(parse_err(src), (code, line, col), "{src}");
    }
}

#[test]
fn missing_initializer_at_end_of_line_should_report() {
    assert_eq!(
        parse_err("fn main() {\n    let x = 1\n    let y\n}"),
        (Code::Expected, 3, 10)
    );
}

#[test]
fn crlf_end_of_line_column_should_match_lf() {
    assert_eq!(
        parse_err("fn main() {\r\n    let y\r\n}\r\n"),
        (Code::Expected, 2, 10)
    );
}

#[test]
fn enum_items_should_parse() {
    let variants = "    A\n    B(i64)\n    C(x: i64, y: [u8])\n";
    for (src, expected) in [
        (
            format!("enum E {{\n{variants}}}"),
            "(enum E A (B i64) (C (x i64) (y [u8])))",
        ),
        (
            format!("enum E {{\n{variants}\n    fn f(self) -> i64 {{ 1 }}\n}}"),
            "(enum E A (B i64) (C (x i64) (y [u8])) (fn f (self) i64 (block 1)))",
        ),
        ("enum E { A }".to_string(), "(enum E A)"),
        ("enum E {}".to_string(), "(enum E)"),
        // A trailing comma ends a payload, as it ends an argument list.
        (
            "enum E {\n    A(i64, E?,)\n}".to_string(),
            "(enum E (A i64 E?))",
        ),
    ] {
        assert_eq!(program(&src), expected, "{src}");
    }
}

#[test]
fn enum_errors_should_report_their_code_and_position() {
    for (src, code, line, col) in [
        ("enum E {\n    A,\n    B\n}", Code::FieldComma, 2, 6),
        (
            "enum E {\n    fn f(self) {}\n    A\n}",
            Code::VariantAfterMethod,
            3,
            5,
        ),
        ("enum E {\n    None\n}", Code::BuiltInName, 2, 5),
        // Each place a declaration can break.
        ("enum {\n}", Code::Expected, 1, 6),
        ("enum E\n", Code::Expected, 1, 7),
        ("enum E { A B }", Code::Expected, 1, 12),
        ("enum E { 1 }", Code::Expected, 1, 10),
        ("enum E { enum }", Code::Expected, 1, 10),
        ("enum E { A(i64 i64) }", Code::Expected, 1, 16),
        ("enum E {\n    A()\n}", Code::Expected, 2, 7),
    ] {
        assert_eq!(parse_err(src), (code, line, col), "{src}");
    }
}

#[test]
fn enum_broken_method_should_recover() {
    let src = "enum E {\n    A\n    fn f(self) {\n        let = 1\n    }\n    fn g(self) -> i64 { 2 }\n}\nfn main() {}";
    let parsed = parsed(src);
    assert_eq!(parsed.diagnostics.len(), 1, "{:?}", parsed.diagnostics);
    assert_eq!(parsed.diagnostics[0].code(), Code::Expected);
    assert_eq!(parsed.program.broken, []);
    assert_eq!(
        parsed.program.to_string(),
        "(enum E A (fn g (self) i64 (block 2)))\n(fn main () unit (block))"
    );
    match parsed.program.items.as_slice() {
        [Item::Enum(e), Item::Function(_)] => {
            assert_eq!(e.broken_methods.len(), 1);
            assert_eq!(e.broken_methods[0].name.as_str(), "f");
        }
        items => panic!("expected an enum and main, found {items:?}"),
    }
}

/// Only the prelude may declare a variant `None`, and so name `Option`'s.
#[test]
fn none_variant_should_parse_only_in_the_prelude() {
    let src = "enum Option<T> {\n    None\n    Some(T)\n}";
    assert_eq!(
        parse(lex(src).expect("source lexes"), true)
            .program
            .to_string(),
        "(enum Option<T> None (Some T))"
    );
    assert_eq!(parse_err(src), (Code::BuiltInName, 2, 5));
}

#[test]
fn broken_enum_should_keep_its_name() {
    let parsed = parsed("enum E {\n    None\n}\nfn main() {}");
    assert!(parsed.checkable);
    let [broken] = parsed.program.broken.as_slice() else {
        panic!(
            "expected one broken item, found {:?}",
            parsed.program.broken
        );
    };
    assert_eq!(
        (broken.name.name.as_str(), broken.kind),
        ("E", BrokenKind::Enum)
    );
}

#[test]
fn unnamed_item_should_end_at_the_next_enum() {
    // `next_line_item` stops at `enum`, so only the first item is lost.
    let parsed = parsed("struct {\n}\nenum E {\n    A\n}");
    assert_eq!(parsed.diagnostics.len(), 1, "{:?}", parsed.diagnostics);
    assert!(!parsed.checkable);
    assert_eq!(parsed.program.to_string(), "(enum E A)");
}

#[test]
fn unnamed_item_with_dangling_operator_should_end_at_the_next_function() {
    let parsed = parsed("let y = 1 +\nfn main() {\n}");
    assert_eq!(parsed.diagnostics.len(), 1, "{:?}", parsed.diagnostics);
    assert!(!parsed.checkable);
    assert_eq!(parsed.program.to_string(), "(fn main () unit (block))");
}

#[test]
fn items_should_parse_in_any_mix() {
    assert_eq!(
        program("fn f() {}\nstruct E {}\nfn g() {}"),
        "(fn f () unit (block))\n(struct E)\n(fn g () unit (block))"
    );
}

#[test]
fn method_params_should_follow_self() {
    assert_eq!(
        program("struct A {\n    fn f(self, a: i64, b: bool) {}\n}"),
        "(struct A (fn f (self (a i64) (b bool)) unit (block)))"
    );
}

#[test]
fn method_without_self_should_be_rejected() {
    assert_eq!(
        parse_err("struct A {\n    fn f() {}\n}"),
        (Code::MethodNeedsSelf, 2, 8)
    );
}

#[test]
fn self_not_first_should_be_rejected() {
    assert_eq!(
        parse_err("struct A {\n    fn f(x: i64, self) {}\n}"),
        (Code::SelfNotFirst, 2, 18)
    );
}

#[test]
fn repeated_self_should_be_rejected() {
    assert_eq!(
        parse_err("struct A {\n    fn f(self, self) {}\n}"),
        (Code::SelfNotFirst, 2, 16)
    );
}

#[test]
fn self_outside_class_should_be_rejected() {
    assert_eq!(parse_err("fn f(self) {}"), (Code::SelfNotFirst, 1, 6));
}

/// Each row is the `--emit ast` text of a declaration with a bound, a conformance list, an
/// associated type or an `extend` block.
#[test]
fn interfaces_extend_and_bounds_should_parse() {
    let rows = [
        ("fn f<T: Ord>() {}", "(fn f<T: Ord> () unit (block))"),
        ("enum E<T: Ord> {}", "(enum E<T: Ord>)"),
        (
            "fn to<T: Convert<Kelvin>>(x: T) {}",
            "(fn to<T: Convert<Kelvin>> ((x T)) unit (block))",
        ),
        (
            "fn f<T: Shape & Same, U>(x: T, y: U.Item, z: [S.Item.Key]?) {}",
            "(fn f<T: Shape & Same, U> ((x T) (y U.Item) (z [S.Item.Key]?)) unit (block))",
        ),
        (
            "interface Shape: Display {\n    fn area(self) -> f64\n}",
            "(interface Shape (: Display) (fn area (self) f64))",
        ),
        (
            "interface Convert<T> { fn convert(self) -> T }",
            "(interface Convert<T> (fn convert (self) T))",
        ),
        (
            "interface Source {\n    type Item: Same & Named\n    fn next(self) -> Item?\n}",
            "(interface Source (type Item: Same & Named) (fn next (self) Item?))",
        ),
        (
            "interface Plain {\n    type Item\n    fn map<U: Same>(self, f: U) -> Self\n}",
            "(interface Plain (type Item) (fn map<U: Same> (self (f U)) Self))",
        ),
        ("interface Marker {}", "(interface Marker)"),
        (
            "enum E: Same {\n    A\n    fn same(self, other: Self) -> bool { true }\n}",
            "(enum E (: Same) A (fn same (self (other Self)) bool (block true)))",
        ),
        (
            "extend Circle {\n    fn grow(self) {}\n}",
            "(extend Circle (fn grow (self) unit (block)))",
        ),
        (
            "extend Celsius: Convert<Kelvin> {\n    fn convert(self) -> Kelvin {}\n}",
            "(extend Celsius: Convert<Kelvin> (fn convert (self) Kelvin (block)))",
        ),
        (
            "extend Wrap: Source {\n    type Item = i64\n}",
            "(extend Wrap: Source (type Item i64))",
        ),
        (
            "extend<T: Same> Stack<T>: Same {\n    fn same(self, other: Self) -> bool { true }\n}",
            "(extend<T: Same> Stack<T>: Same (fn same (self (other Self)) bool (block true)))",
        ),
        ("extend Stack<i64> {}", "(extend Stack<i64>)"),
        // The checker, not the parser, says that these cannot be extended.
        (
            "enum E: Source {\n    A\n    type Item = i64\n}",
            "(enum E (: Source) (type Item i64) A)",
        ),
        ("extend [i64] {}", "(extend [i64])"),
        ("extend<T> T {}", "(extend<T> T)"),
    ];
    for (src, expected) in rows {
        assert_eq!(program(src), expected, "{src}");
    }
}

/// A `;` between two members of an interface or an `extend` block separates them, as in a class
/// (ADR 0028). A `;` after the item is redundant.
#[test]
fn a_semicolon_in_an_interface_or_extend_block_should_end_a_member() {
    for (line, same_line) in [
        (
            "interface Shape {\n    fn area(self) -> f64\n    fn name(self) -> string\n}",
            "interface Shape { fn area(self) -> f64; fn name(self) -> string }",
        ),
        (
            "interface Source {\n    type Item\n    fn next(self) -> Item?\n}",
            "interface Source { type Item; fn next(self) -> Item? }",
        ),
        (
            "extend Circle {\n    fn a(self) {}\n    fn b(self) {}\n}",
            "extend Circle { fn a(self) {}; fn b(self) {} }",
        ),
    ] {
        assert_eq!(program(same_line), program(line), "{same_line}");
    }
    // The words before `fn` stand on one line, so only `between_items` makes the `;` redundant.
    for src in [
        "interface I {};",
        "extend C {};",
        "interface I {}; fn main() {}",
        "extend C {}; fn main() {}",
    ] {
        let ds = parsed(src).diagnostics;
        assert_eq!(
            ds.iter().map(Diagnostic::code).collect::<Vec<_>>(),
            [Code::RedundantSemicolon],
            "{src}"
        );
        assert!(fix_edits(&ds[0]).is_some_and(|(safe, _)| safe), "{src}");
    }
}

/// Each row is the first parse error of a declaration the grammar of interfaces rejects.
#[test]
fn a_malformed_interface_or_extend_block_should_be_rejected() {
    for (src, want) in [
        // A body after a requirement, and a field.
        (
            "interface I {\n    fn f(self) -> i64 { 1 }\n}",
            (Code::InterfaceBody, 2, 23),
        ),
        ("interface I {\n    x: i64\n}", (Code::InterfaceBody, 2, 5)),
        (
            "interface I {\n    mut x: i64\n}",
            (Code::InterfaceBody, 2, 5),
        ),
        // A requirement takes `self` or `mut self`, and its `self` has no type.
        (
            "interface I {\n    fn f()\n}",
            (Code::MethodNeedsSelf, 2, 8),
        ),
        (
            "interface I {\n    fn f(mut self: i64)\n}",
            (Code::Expected, 2, 18),
        ),
        ("interface I {\n    1\n}", (Code::Expected, 2, 5)),
        // `type` is a keyword: it is no name, and it starts an item or a choice only where the
        // grammar reads one.
        ("fn main() {\n    let type = 1\n}", (Code::Expected, 2, 9)),
        ("fn main() {\n    print(p.type)\n}", (Code::Expected, 2, 13)),
        (
            "extend Circle {\n    type Item = i64\n}",
            (Code::Expected, 2, 5),
        ),
        // `extend` and `Self` are keywords, not names.
        ("fn main() {\n    let extend = 1\n}", (Code::Expected, 2, 9)),
        (
            "fn main() {\n    let interface = 1\n}",
            (Code::Expected, 2, 9),
        ),
        // Nothing follows an `extend` target but `:` and `{`.
        ("extend C: A, B {}", (Code::Expected, 1, 12)),
        ("extend C {\n    x: i64\n}", (Code::Expected, 2, 5)),
        ("extend<> C {}", (Code::Expected, 1, 8)),
        (
            "extend C {\n    fn f(self) {} x\n}",
            (Code::Expected, 2, 19),
        ),
        ("extend C: I {\n    type Item\n}", (Code::Expected, 2, 14)),
        (
            "extend C {\n    fn f(mut self: ) {}\n}",
            (Code::Expected, 2, 20),
        ),
        // The pieces of an interface and of an associated type.
        ("interface {}", (Code::Expected, 1, 11)),
        ("interface I<> {}", (Code::Expected, 1, 13)),
        ("interface I x {}", (Code::Expected, 1, 13)),
        ("interface I {\n    type 1\n}", (Code::Expected, 2, 10)),
        // A `:` cannot end a line, so the type is missing where the next line starts.
        ("interface I {\n    type Item:\n}", (Code::Expected, 3, 1)),
        ("interface I {\n    x i64\n}", (Code::Expected, 2, 7)),
        (
            "interface I {\n    fn f(self) x\n}",
            (Code::Expected, 2, 16),
        ),
        ("enum E: {}", (Code::Expected, 1, 9)),
        ("enum E: S {\n    type Item\n}", (Code::Expected, 2, 14)),
        // Only an enum that lists an interface chooses an associated type.
        (
            "enum E {\n    A\n    type Item = i64\n}",
            (Code::Expected, 3, 5),
        ),
        ("fn f(x: S.) {}", (Code::Expected, 1, 10)),
    ] {
        assert_eq!(parse_err(src), want, "{src}");
    }
}

/// A broken `extend` block is named by its target when that is a name, and the parser goes
/// on with the next item; with no name to give, the file is not `checkable`.
#[test]
fn a_broken_extend_block_should_be_named_by_its_target() {
    for (src, name) in [
        ("extend C: {}\nfn main() {}", "C"),
        ("extend<T> Stack<T>: {}\nfn main() {}", "Stack"),
        (
            "extend<T: Same & Convert<K>> Stack<T>: {}\nfn main() {}",
            "Stack",
        ),
    ] {
        let parsed = parsed(src);
        let named: Vec<_> = (parsed.program.broken.iter())
            .map(|b| (b.name.name.as_str(), b.kind))
            .collect();
        assert_eq!(named, [(name, BrokenKind::Extend)], "{src}");
        assert!(parsed.checkable, "{src}");
        assert_eq!(parsed.diagnostics.len(), 1, "{src}");
        assert_eq!(parsed.program.items.len(), 1, "{src}");
    }
    // A type-parameter list that is not closed on the line leaves no name to give.
    for src in [
        "extend {}\nfn main() {}",
        "extend [i64]: {}\nfn main() {}",
        "extend<T {}\nfn main() {}",
        "extend<T\nfn main() {}",
    ] {
        let parsed = parsed(src);
        assert!(parsed.program.broken.is_empty(), "{src}");
        assert!(!parsed.checkable, "{src}");
        assert_eq!(parsed.diagnostics.len(), 1, "{src}");
        assert_eq!(parsed.program.items.len(), 1, "{src}");
    }
    // The last item: the scan meets `Eof`, a `{` or a line break, not another item.
    for src in ["extend<", "extend<T {}", "extend<T\n"] {
        let parsed = parsed(src);
        assert!(parsed.program.broken.is_empty(), "{src}");
        assert!(!parsed.checkable, "{src}");
        assert_eq!(parsed.diagnostics.len(), 1, "{src}");
    }
}

/// The scan for an `extend` target stops at the next item line. An unclosed `<` before it leaves
/// the block unnamed. Each `extend<` line then costs only its own tokens, not the rest of the
/// file. The `>` after the second `extend` must not close the first one's list.
#[test]
fn the_scan_for_an_extend_target_should_stop_at_the_next_item_line() {
    let parsed = parsed("extend<\nextend C> D {}\nfn main() {}");
    let named: Vec<_> = (parsed.program.broken.iter())
        .map(|b| b.name.name.as_str())
        .collect();
    assert_eq!(named, ["C"]);
    assert!(!parsed.checkable);
}

/// A method that holds an error is broken alone: its interface or `extend` block stays
/// intact, with the methods before and after it, and names the lost one.
#[test]
fn a_broken_method_should_not_break_its_interface_or_extend_block() {
    for (src, intact) in [
        ("interface I {\n    fn a(self) {}\n    fn b(self)\n}", 1),
        (
            "extend C {\n    fn a(self) {\n        let = 1\n    }\n    fn b(self) {}\n}",
            1,
        ),
    ] {
        let parsed = parsed(src);
        assert_eq!(parsed.diagnostics.len(), 1, "{src}");
        assert!(parsed.program.broken.is_empty(), "{src}");
        let (methods, lost) = match &parsed.program.items[..] {
            [Item::Interface(i)] => (i.methods.len(), &i.broken_methods),
            [Item::Extend(e)] => (e.methods.len(), &e.broken_methods),
            other => panic!("{src}: expected one item, found {other:?}"),
        };
        assert_eq!(methods, intact, "{src}");
        let lost: Vec<_> = lost.iter().map(|name| name.name.as_str()).collect();
        assert_eq!(lost, ["a"], "{src}");
    }
}

/// A broken `interface` header keeps its name, and the item after it is read.
#[test]
fn a_broken_interface_header_should_keep_its_name() {
    let parsed = parsed("interface Shape: {}\nfn main() {}");
    let named: Vec<_> = (parsed.program.broken.iter())
        .map(|b| (b.name.name.as_str(), b.kind))
        .collect();
    assert_eq!(named, [("Shape", BrokenKind::Interface)]);
    assert!(parsed.checkable);
    assert_eq!(parsed.diagnostics.len(), 1);
    assert_eq!(parsed.program.items.len(), 1);
}

/// An item with no ending line break still stops at `interface` or `extend` on a new line.
/// Errors before it and inside it are both reported.
#[test]
fn interface_and_extend_should_end_the_item_before_them() {
    for (src, codes) in [
        (
            "let x = 1\ninterface I {\n    fn f(self) {}\n}",
            [Code::Expected, Code::InterfaceBody],
        ),
        (
            "let x = 1\nextend C {\n    type Item = i64\n}",
            [Code::Expected, Code::Expected],
        ),
        (
            "fn f() +\ninterface I: {}",
            [Code::Expected, Code::Expected],
        ),
        ("fn f() +\nextend C: {}", [Code::Expected, Code::Expected]),
    ] {
        let found: Vec<_> = (parsed(src).diagnostics.iter())
            .map(Diagnostic::code)
            .collect();
        assert_eq!(found, codes, "{src}");
    }
}

#[test]
fn move_keyword_should_be_e0011_as_name() {
    assert_eq!(
        parse_err("fn main() {\n    let move = 1\n}"),
        (Code::Expected, 2, 9)
    );
}

#[test]
fn move_prefix_should_parse_all_forms() {
    for src in [
        "fn f() { return move x }",
        "fn f() { loop { break move x } }",
        "fn f() { let _ = move c.f }",
        "fn f() { let _ = move (c) }",
        "fn f() { let _ = (move c).size() }",
        "fn f() { let _ = move -1 }",
        "fn f() { let _ = move move c }",
        "fn f(move c: i64) { g(x: move c) }",
    ] {
        drop(parse_ok(src));
    }
}

#[test]
fn move_self_should_display_in_ast() {
    let program = parse_ok("struct S {\n    fn close(move self) {}\n}");
    let printed = program.to_string();
    assert!(printed.contains("((move self)"), "{printed}");
}

/// In an `extend` block the parser cannot tell a class from an enum. It records `mut self` for
/// the checker, with the `: Type` that makes its fix unsafe.
#[test]
fn mut_self_in_an_extend_block_should_be_recorded_not_reported() {
    let rows = [
        (
            "extend Circle {\n    fn area(mut self) {}\n}",
            28..31,
            32..36,
            None,
        ),
        (
            "extend Circle {\n    fn area(mut self, n: i64) {}\n}",
            28..31,
            32..36,
            None,
        ),
        (
            "extend Circle {\n    fn area(mut self: i64) {}\n}",
            28..31,
            32..36,
            Some(36..41),
        ),
    ];
    for (src, keyword, receiver, annotation) in rows {
        let Some(Item::Extend(extend)) = parse_ok(src).items.pop() else {
            panic!("{src}: expected an `extend` block");
        };
        let span = |r: Range<usize>| Span::new(r.start, r.end);
        let want = MutSelf {
            mode: ParamMode::Mut,
            keyword: span(keyword),
            receiver: span(receiver.clone()),
            annotation: annotation.map(span),
        };
        assert_eq!(extend.methods[0].mut_self, Some(want), "{src}");
        assert_eq!(extend.methods[0].self_param, Some(span(receiver)), "{src}");
    }
}

#[test]
fn field_let_should_offer_a_fix() {
    // The rest of the line is a field: `let ` goes, up to the next token.
    for (src, position, edit) in [
        ("struct P {\n    let hp: [Tree?]\n}", (2, 5), (15, 19)),
        ("struct P {\n    let mut hp: i64\n}", (2, 5), (15, 19)),
        ("struct P { let hp: i64 }", (1, 12), (11, 15)),
        ("struct P {\n    let   hp: i64 // note\n}", (2, 5), (15, 21)),
    ] {
        let d = parse_diagnostic(src);
        assert_eq!(d.code(), Code::FieldLet, "{src}");
        assert_eq!(line_col(src, d.span().start()), position, "{src}");
        assert_eq!(
            fix_edits(&d),
            Some((true, vec![(edit.0, edit.1, String::new())])),
            "{src}"
        );
        assert!(d.help().is_none(), "{src}");
    }
}

#[test]
fn let_field_with_extra_tokens_should_give_a_help() {
    for (src, position) in [
        // Not a field, with and without `mut`.
        ("struct P {\n    let hp = 1\n}", (2, 5)),
        ("struct C { let mut n = 0 }", (1, 12)),
        ("struct P {\n    let\n}", (2, 5)),
        // A field, but the line goes on.
        ("struct P {\n    let hp: i64, y: i64\n}", (2, 5)),
        ("struct P {\n    let hp: i64 y\n}", (2, 5)),
        ("struct P {\n    let mut hp: i64 y\n}", (2, 5)),
    ] {
        let d = parse_diagnostic(src);
        assert_eq!(d.code(), Code::FieldLet, "{src}");
        assert_eq!(line_col(src, d.span().start()), position, "{src}");
        assert!(d.help().is_some(), "{src}");
        assert_eq!(fix_edits(&d), None, "{src}");
    }
}

#[test]
fn comma_between_members_should_be_rejected() {
    // The fix is safe: it deletes a comma that ends its line, and replaces any other with `;`.
    for (src, at, expected) in [
        (
            "enum E {\n    A,\n    B\n}",
            (2, 6),
            "enum E {\n    A\n    B\n}",
        ),
        ("enum E { A, B }", (1, 11), "enum E { A; B }"),
        ("enum E { A,   B(i64) }", (1, 11), "enum E { A;   B(i64) }"),
        ("enum E { A, }", (1, 11), "enum E { A }"),
        (
            "enum E {\n    A, // c\n    B\n}",
            (2, 6),
            "enum E {\n    A // c\n    B\n}",
        ),
        (
            "enum E {\n    A,  \n    B\n}",
            (2, 6),
            "enum E {\n    A  \n    B\n}",
        ),
        (
            "enum E {\n    A(i64),\n    B\n}",
            (2, 11),
            "enum E {\n    A(i64)\n    B\n}",
        ),
    ] {
        let d = parse_diagnostic(src);
        assert_eq!(d.code(), Code::FieldComma, "{src}");
        assert_eq!(line_col(src, d.span().start()), at, "{src}");
        assert!(d.help().is_some(), "{src}");
        assert_eq!(fixed(src), expected, "{src}");
        parse_ok(expected);
    }
}

#[test]
fn comma_fix_should_parse_clean() {
    // Each fix, applied to the one comma error, leaves a program that parses clean.
    parse_ok(&fixed("fn main() { match 1 { 0 => 1, _ => 2 } }"));
    // A comma before `}` goes, because a `;` there would be a redundant one.
    let src = "enum E { A, B, }";
    let parsed = parsed(src);
    let positions: Vec<_> = parsed
        .diagnostics
        .iter()
        .map(|d| (d.code(), line_col(src, d.span().start())))
        .collect();
    assert_eq!(
        positions,
        [(Code::FieldComma, (1, 11)), (Code::FieldComma, (1, 14))]
    );
    let fix_first = apply_fix(src, &parsed.diagnostics[0]);
    assert_eq!(fix_first, "enum E { A; B, }");
    assert_eq!(parse_err(&fix_first), (Code::FieldComma, 1, 14));
    parse_ok(&fixed(&fix_first));
    let fix_second = apply_fix(src, &parsed.diagnostics[1]);
    assert_eq!(fix_second, "enum E { A, B }");
    assert_eq!(parse_err(&fix_second), (Code::FieldComma, 1, 11));
    parse_ok(&fixed(&fix_second));
}

#[test]
fn comma_fix_should_keep_text_the_lexer_skipped() {
    // The `$` is a lexer error; the fix must not delete it.
    let src = "enum E { A, $B }";
    let parsed = parsed(src);
    let comma = parsed
        .diagnostics
        .iter()
        .find(|d| d.code() == Code::FieldComma)
        .expect("a comma error");
    assert_eq!(apply_fix(src, comma), "enum E { A; $B }");
    let lexed = lex(src).expect("source lexes");
    assert!(
        lexed
            .diagnostics
            .iter()
            .any(|d| d.code() == Code::UnexpectedCharacter)
    );
}

#[test]
fn comma_after_a_method_should_not_be_a_field_comma() {
    assert_eq!(
        parse_err("struct C {\n fn f(self) {},\n}"),
        (Code::Expected, 2, 15)
    );
}

/// GIVEN `struct P { mut x: i64 }`
/// WHEN it is parsed
/// THEN the one diagnostic is E0175 at 1:12, and its safe fix gives `struct P { x: i64 }`
#[test]
fn struct_field_with_mut_should_report_its_word_and_a_safe_fix() {
    let src = "struct P { mut x: i64 }";
    let d = parse_diagnostic(src);
    assert_eq!(d.code(), Code::StructFieldMut);
    assert_eq!(line_col(src, d.span().start()), (1, 12));
    assert_eq!(apply_fix(src, &d), "struct P { x: i64 }");
    assert!(fix_edits(&d).is_some_and(|(safe, _)| safe));
}

#[test]
fn mut_self_outside_receiver_should_be_rejected() {
    assert_eq!(parse_err("fn f(mut self) {}"), (Code::SelfNotFirst, 1, 10));
}

/// GIVEN `fn f(mut xs: [i64], n: i64) {}`
/// WHEN it is parsed
/// THEN the first parameter is `mut`, the second is not, and nothing is reported
#[test]
fn mut_parameter_should_parse() {
    let f = first_fn("fn f(mut xs: [i64], n: i64) {}");
    let mutable: Vec<_> = f.params.iter().map(|p| p.mode.is_mut()).collect();
    assert_eq!(mutable, [true, false]);
}

#[test]
fn mut_before_neither_self_nor_a_name_should_be_expected() {
    assert_eq!(parse_err("fn f(mut 1) {}"), (Code::Expected, 1, 6));
}

/// GIVEN a struct with a `mut` field and a struct with a syntax error
/// WHEN the parser reads them
/// THEN the first is a struct item that keeps its `struct` keyword and reads the field as
/// not mutable. The second keeps its name as a broken struct
#[test]
fn struct_items_should_parse_like_classes() {
    let parsed = parsed("struct   P { mut x: i64 }\nstruct Q {\n    y i64\n}\n");
    assert_eq!(parsed.program.to_string(), "(struct P (x i64))");
    let [Item::Struct(p)] = parsed.program.items.as_slice() else {
        panic!("expected struct P alone, found {:?}", parsed.program.items);
    };
    assert_eq!(p.keyword, Span::new(0, 6));
    let [Broken { name, kind, .. }] = parsed.program.broken.as_slice() else {
        panic!(
            "expected one broken item, found {:?}",
            parsed.program.broken
        );
    };
    assert_eq!((name.name.as_str(), *kind), ("Q", BrokenKind::Struct));
}

#[test]
fn earliest_error_in_an_item_should_win() {
    // The parse error comes first here.
    assert_eq!(
        parse_err("fn main() {\n    let = 1 $\n}\n"),
        (Code::Expected, 2, 9)
    );
    // On a tie, the lexer's error wins: it may have caused the parse error.
    assert_eq!(
        parse_err("fn main() {\n    let 0x = 1\n}\n"),
        (Code::BasePrefixWithoutDigits, 2, 9)
    );
    // The parser no longer reports a pattern with no `else`, so the lexer's error, at the
    // first `_`, stands alone.
    assert_eq!(
        parse_err("fn main() {\n    let 1__2 = 1\n}\n"),
        (Code::DigitSeparator, 2, 10)
    );
    // A pattern with no `else` is the checker's, which does not run on a broken item: the
    // parse error after it shows alone.
    assert_eq!(
        parse_err("fn main() {\n    let One(n) = w\n    let = 1\n}\n"),
        (Code::Expected, 3, 9)
    );
}

#[test]
fn lexer_error_outside_every_item_should_stay() {
    let parsed = parsed("fn f() {} $\nfn main() {}\n");
    let codes: Vec<_> = parsed.diagnostics.iter().map(Diagnostic::code).collect();
    assert_eq!(codes, [Code::UnexpectedCharacter]);
    assert!(parsed.checkable);
    assert_eq!(parsed.program.broken, []);
    assert_eq!(parsed.program.items.len(), 2);
}

#[test]
fn item_cut_off_by_eof_should_report_expected() {
    assert_eq!(
        parse_err("fn main() {}\nfn f() ->"),
        (Code::Expected, 2, 10)
    );
}

#[test]
#[expect(clippy::too_many_lines, reason = "one row of the table for each case")]
fn checked_should_keep_recovered_errors_before_a_fatal_error() {
    let unchanged = [
        (
            "slice colon before lexer error, unchanged",
            "fn main() {\n    let a = [1]\n    let _ = a[1:]\n    $\n}".to_string(),
            vec![
                (Code::ForeignRange, (3, 16)),
                (Code::UnexpectedCharacter, (4, 5)),
            ],
            Some((
                0,
                false,
                "fn main() {\n    let a = [1]\n    let _ = a[1..]\n    $\n}".to_string(),
            )),
        ),
        (
            "format spec before lexer error, unchanged",
            "fn main() {\n    print(\"{x:+}\")\n    $\n}".to_string(),
            vec![
                (Code::UnsupportedFormatSpec, (2, 14)),
                (Code::UnexpectedCharacter, (3, 5)),
            ],
            None,
        ),
        (
            "lexer error before slice colon, unchanged",
            "fn main() {\n    let a = [1]\n    $\n    let _ = a[1:]\n}".to_string(),
            vec![(Code::UnexpectedCharacter, (3, 5))],
            None,
        ),
        (
            "lexer error before format spec, unchanged",
            "fn main() {\n    $\n    print(\"{x:+}\")\n}".to_string(),
            vec![(Code::UnexpectedCharacter, (2, 5))],
            None,
        ),
        (
            "with_methods comma after broken method parse error and outer $, unchanged",
            "struct S {\n    fn f(self) { let = 1 }\n    x: i64,\n    $\n}".to_string(),
            vec![(Code::Expected, (2, 22))],
            None,
        ),
        (
            "unnamed broken extend after $ with 123, unchanged",
            "$\nextend [i64] {\n    fn f(self) { print(xs[:-1]) }\n    123\n}".to_string(),
            vec![(Code::UnexpectedCharacter, (1, 1))],
            None,
        ),
    ];
    assert_diagnostic_fix_table(&unchanged);

    let rows = [
        (
            "slice colon before parse error",
            "fn main() {\n    let a = [1]\n    let _ = a[1:]\n    let = 2\n}".to_string(),
            vec![(Code::ForeignRange, (3, 16)), (Code::Expected, (4, 9))],
            Some((
                0,
                false,
                "fn main() {\n    let a = [1]\n    let _ = a[1..]\n    let = 2\n}".to_string(),
            )),
        ),
        (
            "format spec before parse error",
            "fn main() {\n    print(\"{x:+}\")\n    let = 2\n}".to_string(),
            vec![
                (Code::UnsupportedFormatSpec, (2, 14)),
                (Code::Expected, (3, 9)),
            ],
            None,
        ),
        (
            "struct comma, parse error, then lexer error",
            "struct S {\n    x: i64,\n    y: ,\n    z: $\n}".to_string(),
            vec![(Code::FieldComma, (2, 11)), (Code::Expected, (3, 8))],
            Some((
                0,
                true,
                "struct S {\n    x: i64\n    y: ,\n    z: $\n}".to_string(),
            )),
        ),
    ];
    assert_diagnostic_fix_table(&rows);

    let code_rows = [
        (
            "two negative colon slices before parse error",
            "fn main() {\n    let xs = [1, 2, 3]\n    print(xs[:-1])\n    print(xs[-2:])\n    print(xs[1.0[].:-1])\n}",
            vec![
                (Code::ForeignRange, (3, 15)),
                (Code::ForeignRange, (4, 14)),
                (Code::Expected, (5, 18)),
            ],
        ),
        (
            "two non-negative colon slices before parse error",
            "fn main() {\n    let xs = [1, 2, 3]\n    print(xs[1:])\n    print(xs[:2])\n    print(xs[1.0[].:-1])\n}",
            vec![
                (Code::ForeignRange, (3, 15)),
                (Code::ForeignRange, (4, 14)),
                (Code::Expected, (5, 18)),
            ],
        ),
        (
            "whole colon slice and negative colon slice before parse error",
            "fn main() {\n    let xs = [1, 2, 3]\n    print(xs[:])\n    print(xs[:-1])\n    let = 2\n}",
            vec![
                (Code::ForeignRange, (3, 14)),
                (Code::ForeignRange, (4, 15)),
                (Code::Expected, (5, 9)),
            ],
        ),
        (
            "two match arm commas before parse error",
            "fn main() {\n    match 1 {\n        0 => 1,\n        1 => 2,\n        _ => 1.0[]\n    }\n}",
            vec![
                (Code::FieldComma, (3, 15)),
                (Code::FieldComma, (4, 15)),
                (Code::Expected, (5, 18)),
            ],
        ),
        (
            "two struct mut fields before broken method and outer $",
            "struct S {\n    mut x: i64\n    mut y: i64\n    fn f(self) { let _ = 1.0[] }\n    $\n}",
            vec![
                (Code::StructFieldMut, (2, 5)),
                (Code::StructFieldMut, (3, 5)),
                (Code::Expected, (4, 30)),
            ],
        ),
        (
            "two format specs before parse error",
            "fn main() {\n    print(\"{x:+}\")\n    print(\"{y:+}\")\n    let _ = 1.0[]\n}",
            vec![
                (Code::UnsupportedFormatSpec, (2, 14)),
                (Code::UnsupportedFormatSpec, (3, 14)),
                (Code::Expected, (4, 17)),
            ],
        ),
        (
            "mixed colon slice and format spec before parse error",
            "fn main() {\n    let xs = [1, 2, 3]\n    print(xs[:-1])\n    print(\"{xs:+}\")\n    let _ = 1.0[]\n}",
            vec![
                (Code::ForeignRange, (3, 15)),
                (Code::UnsupportedFormatSpec, (4, 15)),
                (Code::Expected, (5, 17)),
            ],
        ),
        (
            "const colon slice before parse error",
            "const A = [1, 2][:-1] + 1.0[]",
            vec![(Code::ForeignRange, (1, 19)), (Code::Expected, (1, 29))],
        ),
        (
            "struct method two colon slices before parse error",
            "struct S {\n    fn f(self) {\n        let xs = [1, 2, 3]\n        print(xs[:-1])\n        print(xs[-2:])\n        print(xs[1.0[].:-1])\n    }\n}",
            vec![
                (Code::ForeignRange, (4, 19)),
                (Code::ForeignRange, (5, 18)),
                (Code::Expected, (6, 22)),
            ],
        ),
        (
            "extend method two colon slices before parse error",
            "struct S {}\nextend S {\n    fn f(self) {\n        let xs = [1, 2, 3]\n        print(xs[:-1])\n        print(xs[-2:])\n        print(xs[1.0[].:-1])\n    }\n}",
            vec![
                (Code::ForeignRange, (5, 19)),
                (Code::ForeignRange, (6, 18)),
                (Code::Expected, (7, 22)),
            ],
        ),
        (
            "enum two commas before parse error",
            "enum E {\n    A,\n    B,\n    123\n}",
            vec![
                (Code::FieldComma, (2, 6)),
                (Code::FieldComma, (3, 6)),
                (Code::Expected, (4, 5)),
            ],
        ),
    ];
    for (name, src, want) in code_rows {
        let ds = parsed(src).diagnostics;
        let got: Vec<_> = ds
            .iter()
            .map(|d| (d.code(), line_col(src, d.span().start())))
            .collect();
        assert_eq!(got, want, "row `{name}`");
    }
}

#[test]
fn field_comma_should_recover_and_report_later_errors() {
    let rows = [
        (
            "struct broken method",
            "// G\nstruct Point {\n    x: i6,\n    y: i \n    fn move_by( self, ad_l \"\").len()\n}\nfn f(mut p: Point) {\n    p.move_by(1, 1)\n}\n\nfn local() {d()\n}\n",
            vec![(Code::FieldComma, (3, 10)), (Code::Expected, (5, 28))],
            None,
        ),
        (
            "enum broken method",
            "enum E {\n    A,\n    B\n    fn bump(mut self, x \"\") {}\n}\nfn f(mut e: E) {\n    e.bump(1)\n}\nfn main() {}",
            vec![(Code::FieldComma, (2, 6)), (Code::Expected, (4, 25))],
            None,
        ),
        (
            "struct same-line lexer error",
            "struct S {\n    x: i64, fn f(self, $) {}\n}\nfn g(mut s: S) {\n    s.f()\n}\nfn main() {}",
            vec![
                (Code::FieldComma, (2, 11)),
                (Code::UnexpectedCharacter, (2, 24)),
            ],
            None,
        ),
        (
            "enum comma semicolon, unchanged",
            "enum E { A,; B }",
            vec![(Code::FieldComma, (1, 11))],
            Some((0, "enum E { A; B }")),
        ),
        (
            "match arm comma semicolon, unchanged",
            "fn main() { match 1 { 0 => print(1),; _ => print(2) } }",
            vec![(Code::FieldComma, (1, 36))],
            Some((0, "fn main() { match 1 { 0 => print(1); _ => print(2) } }")),
        ),
        (
            "struct comma space semicolon, unchanged",
            "struct S {\n    x: i64, ;\n    y: i64\n}",
            vec![(Code::FieldComma, (2, 11))],
            Some((0, "struct S {\n    x: i64 ;\n    y: i64\n}")),
        ),
        (
            "enum two commas",
            "enum E { A, B, }",
            vec![(Code::FieldComma, (1, 11)), (Code::FieldComma, (1, 14))],
            None,
        ),
        (
            "enum comma and lexer error",
            "enum E { A, $B }",
            vec![
                (Code::FieldComma, (1, 11)),
                (Code::UnexpectedCharacter, (1, 13)),
            ],
            Some((0, "enum E { A; $B }")),
        ),
        (
            "match two commas",
            "fn main() { match 1 { 0 => 1, 1 => 2, _ => 3 } }",
            vec![(Code::FieldComma, (1, 29)), (Code::FieldComma, (1, 37))],
            None,
        ),
        (
            "struct comma before parse error",
            "struct S {\n    x: i64,\n    123\n}",
            vec![(Code::FieldComma, (2, 11)), (Code::Expected, (3, 5))],
            Some((0, "struct S {\n    x: i64\n    123\n}")),
        ),
    ];
    for (name, src, want_codes, want_fix) in rows {
        let ds = parsed(src).diagnostics;
        let got: Vec<_> = ds
            .iter()
            .map(|d| (d.code(), line_col(src, d.span().start())))
            .collect();
        assert_eq!(got, want_codes, "row `{name}`");
        if let Some((idx, want_after)) = want_fix {
            let edits = fix_edits(&ds[idx]).expect("row should have fix");
            assert!(edits.0, "row `{name}` fix should be safe");
            assert_eq!(apply_fix(src, &ds[idx]), want_after, "row `{name}`");
        }
    }
}

#[test]
fn comma_recovery_should_keep_the_item_intact() {
    for src in [
        "enum E { A,; B }",
        "fn main() { match 1 { 0 => print(1),; _ => print(2) } }",
        "struct S { x: i64, fn f(self) { $ } }",
        "struct S { x: i64, fn f(self, $) {} y: i64 }",
    ] {
        assert!(parsed(src).program.broken.is_empty(), "{src}");
    }
}

#[test]
fn trailing_lexer_error_after_open_range_const_should_not_be_dropped() {
    // `..` cannot end a statement, so `Eof` sits before the trailing `$`.
    let src = "const A = 1.. $";
    let out = parsed(src);
    let found: Vec<_> = out
        .diagnostics
        .iter()
        .map(|d| (d.code(), line_col(src, d.span().start())))
        .collect();
    assert_eq!(found, [(Code::UnexpectedCharacter, (1, 15))]);
    assert_eq!(out.program.items.len(), 0);
}

#[test]
fn comma_separated_members_should_scan_linearly() {
    use std::fmt::Write as _;
    let steps = |src: &str| {
        ITEM_END_STEPS.set(0);
        parsed(src);
        ITEM_END_STEPS.get()
    };
    let enum_src = |n: usize| {
        let mut body = String::new();
        for i in 0..n {
            let _ = writeln!(body, "    V{i},");
        }
        format!("enum E {{\n{body}}}")
    };
    let struct_src = |n: usize| {
        let fields: Vec<_> = (0..n).map(|i| format!("f{i}: i64")).collect();
        format!("struct S {{ {} }}", fields.join(", "))
    };
    let struct_methods_src = |n: usize| {
        let mut body = String::new();
        for i in 0..n {
            let _ = writeln!(body, "    f{i}: i64,\n    fn m{i}(self) {{}}");
        }
        format!("struct S {{\n{body}}}")
    };
    let cases: [(&str, &dyn Fn(usize) -> String); 3] = [
        ("multiline enum", &enum_src),
        ("single-line struct", &struct_src),
        ("struct with methods, unchanged", &struct_methods_src),
    ];
    for (row, build) in cases {
        crate::mir::tests::assert_near_linear_for(
            &format!("{row}: "),
            steps(&build(100)),
            steps(&build(200)),
            steps(&build(300)),
        );
    }
}

#[test]
fn with_methods_should_keep_lexer_error_inside_broken_method_beside_outer_lexer_error() {
    let unchanged = [(
        "outer lexer error before broken method, unchanged",
        "struct S {\n    x: i64,\n    $\n    fn f(self) { $ }\n    y: i64\n}",
        vec![
            (Code::FieldComma, (2, 11)),
            (Code::UnexpectedCharacter, (3, 5)),
        ],
    )];
    for (row, src, want) in unchanged {
        let ds = parsed(src).diagnostics;
        let got: Vec<_> = ds
            .iter()
            .map(|d| (d.code(), line_col(src, d.span().start())))
            .collect();
        assert_eq!(got, want, "row `{row}`");
        let breaches = crate::on_compiler_stack(|| crate::front_end::safe_fix_breaches(src));
        assert!(breaches.is_empty(), "row `{row}`: {breaches:?}");
    }

    let rows = [
        (
            "parse error in method with outer lexer error",
            "struct S {\n    x: i64,\n    fn f(self) { let = 1 }\n    $\n    y: i64\n}",
            vec![(Code::FieldComma, (2, 11)), (Code::Expected, (3, 22))],
        ),
        (
            "struct comma before broken method and outer lexer error",
            "struct S {\n    x: i64,\n    fn f(self) { $ }\n    $\n    y: i64\n}",
            vec![
                (Code::FieldComma, (2, 11)),
                (Code::UnexpectedCharacter, (3, 18)),
            ],
        ),
        (
            "enum comma before broken method and outer lexer error",
            "enum E {\n    A,\n    fn f(self) { $ }\n    $\n    B\n}",
            vec![
                (Code::FieldComma, (2, 6)),
                (Code::UnexpectedCharacter, (3, 18)),
            ],
        ),
    ];
    for (row, src, want) in rows {
        let ds = parsed(src).diagnostics;
        let got: Vec<_> = ds
            .iter()
            .map(|d| (d.code(), line_col(src, d.span().start())))
            .collect();
        assert_eq!(got, want, "row `{row}`");
        let breaches = crate::on_compiler_stack(|| crate::front_end::safe_fix_breaches(src));
        assert!(breaches.is_empty(), "row `{row}`: {breaches:?}");
    }
}

#[test]
fn lexer_error_before_unnamed_extend_should_be_reported() {
    let codes_of = |src: &str, ds: &[Diagnostic]| {
        ds.iter()
            .map(|d| (d.code(), line_col(src, d.span().start())))
            .collect::<Vec<_>>()
    };
    let parsed_rows = [
        (
            "$ before unnamed slice extend",
            "$\nextend [i64] {}\nfn main() {}",
            vec![(Code::UnexpectedCharacter, (1, 1))],
        ),
        (
            "$ same line before unnamed slice extend",
            "$ extend [i64] {}\nfn main() {}",
            vec![(Code::UnexpectedCharacter, (1, 1))],
        ),
        (
            "$ before unnamed parenthesized extend",
            "struct Foo {}\n$\nextend (Foo) {}\nfn main() {}",
            vec![(Code::UnexpectedCharacter, (2, 1))],
        ),
        (
            "$ before broken unnamed extend with inner $",
            "$\nextend [i64] {\n    fn f(self) { print(xs[:-1]) }\n    $\n}",
            vec![(Code::UnexpectedCharacter, (1, 1))],
        ),
    ];
    for (row, src, want) in parsed_rows {
        assert_eq!(codes_of(src, &parsed(src).diagnostics), want, "row `{row}`");
    }

    let front_end_rows = [
        (
            "$ before unnamed slice extend",
            "$\nextend [i64] {}\nfn main() {}",
            vec![
                (Code::UnexpectedCharacter, (1, 1)),
                (Code::CannotExtend, (2, 8)),
            ],
        ),
        (
            "$ same line before unnamed slice extend",
            "$ extend [i64] {}\nfn main() {}",
            vec![
                (Code::UnexpectedCharacter, (1, 1)),
                (Code::CannotExtend, (1, 10)),
            ],
        ),
        (
            "$ before unnamed parenthesized primitive extend",
            "$\nextend (i64) {}\nfn main() {}",
            vec![
                (Code::UnexpectedCharacter, (1, 1)),
                (Code::CannotExtend, (2, 9)),
            ],
        ),
        (
            "$ before unnamed Self extend",
            "$\nextend Self {}\nfn main() {}",
            vec![
                (Code::UnexpectedCharacter, (1, 1)),
                (Code::SelfOutside, (2, 8)),
            ],
        ),
        (
            "$ before generic unnamed extend",
            "$\nextend<T> [T] {}\nfn main() {}",
            vec![
                (Code::UnexpectedCharacter, (1, 1)),
                (Code::CannotExtend, (2, 11)),
            ],
        ),
        (
            "$ after struct before unnamed slice extend",
            "struct S {}\n$\nextend [i64] {}\nfn main() {}",
            vec![
                (Code::UnexpectedCharacter, (2, 1)),
                (Code::CannotExtend, (3, 8)),
            ],
        ),
    ];
    for (row, src, want) in front_end_rows {
        let ds = crate::on_compiler_stack(|| crate::front_end::front_end(src).1);
        assert_eq!(codes_of(src, &ds), want, "row `{row}`");
    }

    let unchanged = [
        (
            "$ before broken unnamed extend with inner 123, unchanged",
            "$\nextend [i64] {\n    fn f(self) { print(xs[:-1]) }\n    123\n}",
            vec![(Code::UnexpectedCharacter, (1, 1))],
        ),
        (
            "$ inside unnamed extend header, unchanged",
            "extend $ [i64] {}\nfn main() {}",
            vec![(Code::UnexpectedCharacter, (1, 8))],
        ),
    ];
    for (row, src, want) in unchanged {
        assert_eq!(codes_of(src, &parsed(src).diagnostics), want, "row `{row}`");
    }
}
