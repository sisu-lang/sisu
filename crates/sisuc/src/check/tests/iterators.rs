//! Tests for `Range<T>`, `$ArrayIter<T>`, `Iterator`, `Iterable`, and copyable `Iterator`.

use super::*;

#[test]
fn move_only_array_should_reject_iter_while_allowing_for() {
    let src = "\
struct File: NoCopy {
    fd: i64
}

fn main() {
    let files = [File(fd: 1)]
    let _ = files.iter()
}
";
    let ds = diags(src);
    let found: Vec<_> = ds.iter().map(Diagnostic::code).collect();
    assert_eq!(found, [Code::MoveOnlyNeedsCopy], "{ds:?}");

    let for_src = "\
struct File: NoCopy {
    fd: i64
}

fn main() {
    let files = [File(fd: 1)]
    for f in files {
        print(f.fd)
    }
}
";
    clean(for_src);

    let bound_src = "\
struct File: NoCopy {
    fd: i64
}

fn take<S: NoCopy & Iterable>(s: S) {}

fn main() {
    let files = [File(fd: 1)]
    take(files)
}
";
    codes(bound_src, &[(Code::NotConform, (9, 10))]);
}

#[test]
fn conforming_to_both_iterator_and_iterable_should_be_defined_twice() {
    let copyable = "\
struct Both: Iterator, Iterable {
    type Item = i64
    type Iter = Both
    fn next(mut self) -> i64? { None }
    fn iter(self) -> Both { self }
}

fn main() {}
";
    codes(copyable, &[(Code::DefinedTwice, (1, 24))]);

    let reversed = "\
struct Both {
    x: i64
}

extend Both: Iterable {
    type Item = i64
    type Iter = Both
    fn iter(self) -> Both { self }
}

extend Both: Iterator {
    type Item = i64
    fn next(mut self) -> i64? { None }
}

fn main() {}
";
    codes(reversed, &[(Code::DefinedTwice, (11, 14))]);

    let move_only = "\
struct MoveBoth: NoCopy, Iterator, Iterable {
    type Item = i64
    type Iter = MoveBoth
    fn next(mut self) -> i64? { None }
    fn iter(self) -> MoveBoth { MoveBoth() }
}

fn main() {}
";
    codes(
        move_only,
        &[
            (Code::DefinedTwice, (1, 36)),
            (Code::MoveOnlyNeedsCopy, (3, 17)),
        ],
    );

    let own_iter = "\
struct Counter: Iterator {
    type Item = i64
    n: i64
    fn next(mut self) -> i64? { None }
    fn iter(self) -> Counter { self }
}

fn main() {}
";
    codes(own_iter, &[(Code::DefinedTwice, (5, 8))]);

    let specialized_iter = "\
struct Box<T> {
    v: T
}

extend<T> Box<T>: Iterator {
    type Item = i64
    fn next(mut self) -> i64? { None }
}

extend Box<i64> {
    fn iter(self) -> i64 { 42 }
}

fn main() {}
";
    codes(specialized_iter, &[(Code::DefinedTwice, (11, 8))]);
}

#[test]
fn temporary_iter_next_should_be_e0021() {
    let src = "\
fn main() {
    let xs = [1, 2]
    let _ = xs.iter().next()
}
";
    codes(src, &[(Code::AssignToExpression, (3, 13))]);
}

#[test]
fn const_range_should_be_constant_not_known() {
    let src = "const R = 1..3\nfn main() {}\n";
    codes(src, &[(Code::ConstantNotKnown, (1, 11))]);
}

#[test]
fn return_array_iter_should_be_e0037_without_fix() {
    let src = "\
fn f(xs: [i64]) {
    return xs.iter()
}

fn main() {}
";
    let ds = diags(src);
    let [d] = ds.as_slice() else {
        panic!("expected one diagnostic: {ds:?}");
    };
    assert_eq!(d.code(), Code::UnexpectedReturnValue);
    assert!(d.fixes().is_empty(), "should have no fix: {d:?}");
}

#[test]
fn whole_type_name_should_reject_hidden_dollar_types() {
    let src = "fn main() {}\n";
    let parsed = parse_ok(src);
    let prelude = prelude_program(PRELUDE_SOURCE);
    let mut checker = Checker::new(&parsed, src, &prelude.text);
    let items: Vec<&ast::Item> = parsed.items.iter().chain(&prelude.program.items).collect();
    drop(checker.declare_items(&items, parsed.items.len(), &parsed.broken));
    let iter_id = (0..checker.structs.len())
        .find(|&i| checker.structs[i].name.name.as_str() == "$ArrayIter")
        .map(tir::StructId)
        .expect("hidden.sisu should declare $ArrayIter");
    let iter_i64 = Type::intern(TypeKind::Struct(iter_id, TypeArgs::intern(&[Type::I64])));
    assert_eq!(checker.whole_type_name(iter_i64), None);
    assert_eq!(checker.whole_type_name(Type::array(iter_i64)), None);
    assert_eq!(checker.type_name(iter_i64), "<iterator of i64>");
    assert_eq!(
        checker.type_name(Type::array(iter_i64)),
        "[<iterator of i64>]"
    );
}

#[test]
fn array_passed_to_iterator_bound_should_report_not_conform() {
    let src = "\
fn take<I: Iterator<Item = i64>>(it: I) -> i64 {
    let mut copy = it.iter()
    copy.next() ?? 0
}

fn main() {
    let xs = [1, 2]
    print(take(xs))
}
";
    codes(src, &[(Code::NotConform, (8, 16))]);
}

#[test]
fn stored_range_write_should_be_e0021() {
    let array_src = "\
fn main() {
    let mut xs = [1, 2, 3]
    let r = 0..2
    xs[r] = [9]
}
";
    codes(array_src, &[(Code::AssignToExpression, (4, 5))]);

    let string_src = "\
fn main() {
    let mut s = \"abc\"
    let r = 0..2
    s[r] = \"x\"
}
";
    codes(string_src, &[(Code::AssignToExpression, (4, 5))]);

    let immutable_src = "\
fn main() {
    let xs = [1, 2, 3]
    let r = 0..2
    xs[r] = [9]
}
";
    codes(immutable_src, &[(Code::AssignToExpression, (4, 5))]);
}

#[test]
fn copyable_iterator_should_imply_iterable() {
    let src = "\
struct Counter: Iterator {
    type Item = i64
    n: i64
    fn next(mut self) -> i64? {
        if self.n <= 0 {
            return None
        }
        self.n -= 1
        Some(self.n)
    }
}

fn first<I: Iterator<Item = i64>>(it: I) -> i64? {
    let mut copy = it.iter()
    copy.next()
}

fn take_iterable<S: Iterable<Item = i64>>(s: S) -> S.Iter {
    s.iter()
}

fn main() {
    let c = Counter(n: 2)
    print(first(c) ?? -1)
    let _ = take_iterable(c)
    let r = 0..3
    print(first(r) ?? -1)
    let _ = take_iterable(r)
}
";
    clean(src);
}

#[test]
fn move_only_iterator_should_not_imply_iterable() {
    let src = "\
struct Lines: NoCopy, Iterator {
    type Item = string
    done: bool
    fn next(mut self) -> string? {
        None
    }
}

fn take_iterable<S: NoCopy & Iterable<Item = string>>(s: S) {
    let _ = s.iter()
}

fn main() {
    let ls = Lines(done: true)
    take_iterable(ls)
}
";
    codes(src, &[(Code::NotConform, (15, 19))]);
}

#[test]
fn generated_iter_should_reject_type_arguments() {
    let known = "\
fn main() {
    let r = 0..3
    let _ = r.iter<i64>()
}
";
    codes(known, &[(Code::TypeArguments, (3, 19))]);

    let unknown = "\
fn main() {
    let r = 0..3
    let _ = r.iter<NopeNotAType>()
}
";
    codes(unknown, &[(Code::TypeArguments, (3, 19))]);

    let args_src = "\
fn main() {
    let r = 0..3
    let _ = r.iter(1)
}
";
    let found: Vec<_> = diags(args_src).into_iter().map(|d| d.code()).collect();
    assert_eq!(found, [Code::ArgumentCount]);
}

#[test]
fn constructed_range_should_work_in_index_slice_get_and_reject_write() {
    let read_src = "\
fn main() {
    let xs = [10, 20, 30, 40]
    let s = \"abcd\"
    let r = Range(start: 1, end: 3, inclusive: false, done: false)
    print(xs[r])
    print(s[r])
    print(s.get(r) ?? \"none\")
}
";
    clean(read_src);

    let write_src = "\
fn main() {
    let mut xs = [10, 20, 30, 40]
    let r = Range(start: 1, end: 3, inclusive: false, done: false)
    xs[r] = [9]
}
";
    codes(write_src, &[(Code::AssignToExpression, (4, 5))]);
}

const MOVE_ONLY_ITER_PRELUDE: &str = "\
struct Lines: NoCopy, Iterator {
    type Item = string
    done: bool

    fn next(mut self) -> string? {
        None
    }
}

fn open_lines() -> Lines {
    Lines(done: false)
}

struct Bag: NoCopy, Iterable {
    type Item = i64
    type Iter = Range<i64>
    count: i64

    fn iter(self) -> Range<i64> {
        0..self.count
    }
}

struct CopyBag: Iterable {
    type Item = i64
    type Iter = Range<i64>
    count: i64

    fn iter(self) -> Range<i64> {
        0..self.count
    }
}

struct File: NoCopy {
    fd: i64
}
";

fn move_iter_line(rel: usize) -> usize {
    MOVE_ONLY_ITER_PRELUDE.lines().count() + 1 + rel
}

#[test]
fn for_move_only_iterator_should_require_move_on_movable_places() {
    let cases = [
        (
            "let mut variable",
            "fn main() {\n    let mut lines = open_lines()\n    for s in lines { print(s) }\n}",
            vec![(Code::MoveRequired, (move_iter_line(3), 14))],
        ),
        (
            "let variable",
            "fn main() {\n    let lines = open_lines()\n    for s in lines { print(s) }\n}",
            vec![(Code::MoveRequired, (move_iter_line(3), 14))],
        ),
        (
            "mut parameter",
            "fn read(mut lines: Lines) {\n    for s in lines { print(s) }\n}\nfn main() {}",
            vec![(Code::MoveRequired, (move_iter_line(2), 14))],
        ),
    ];
    for (name, body, want) in cases {
        let src = format!("{MOVE_ONLY_ITER_PRELUDE}\n{body}\n");
        let ds = diags(&src);
        let got: Vec<_> = ds
            .iter()
            .filter(|d| d.severity() == Severity::Error)
            .map(|d| (d.code(), line_col(&src, d.span().start())))
            .collect();
        assert_eq!(got, want, "row: {name}; diags: {ds:?}");
    }
}

#[test]
fn for_move_only_iterator_should_reject_non_movable_places() {
    let cases = [
        (
            "plain param",
            "fn show(ls: Lines) {\n    for s in ls { print(s) }\n}\nfn main() {}",
            vec![(Code::CannotMove, (move_iter_line(2), 14))],
        ),
        (
            "plain self",
            "extend Lines {\n    fn dump(self) {\n        for s in self { print(s) }\n    }\n}\nfn main() {}",
            vec![(Code::CannotMove, (move_iter_line(3), 18))],
        ),
        (
            "if let read binding",
            "fn show(o: Lines?) {\n    if let Some(ls) = o {\n        for s in ls { print(s) }\n    }\n}\nfn main() {}",
            vec![(Code::CannotMove, (move_iter_line(3), 18))],
        ),
        (
            "array element",
            "fn show(xs: [Lines]) {\n    for s in xs[0] { print(s) }\n}\nfn main() {}",
            vec![(Code::CannotMove, (move_iter_line(2), 14))],
        ),
    ];
    for (name, body, want) in cases {
        let src = format!("{MOVE_ONLY_ITER_PRELUDE}\n{body}\n");
        let ds = diags(&src);
        let got: Vec<_> = ds
            .iter()
            .map(|d| (d.code(), line_col(&src, d.span().start())))
            .collect();
        assert_eq!(got, want, "row: {name}; diags: {ds:?}");
    }
}

#[test]
fn for_move_source_should_mark_iterator_moved() {
    let cases = [
        (
            "move-only iterator used after loop",
            "fn main() {\n    let mut lines = open_lines()\n    for s in move lines {}\n    let _ = lines.next()\n}",
            vec![(Code::UseAfterMove, (move_iter_line(4), 13))],
        ),
        (
            "copyable range iterator used after move loop",
            "fn main() {\n    let r = 0..3\n    for x in move r {}\n    print(r)\n}",
            vec![(Code::UseAfterMove, (move_iter_line(4), 11))],
        ),
    ];
    for (name, body, want) in cases {
        let src = format!("{MOVE_ONLY_ITER_PRELUDE}\n{body}\n");
        let ds = diags(&src);
        let got: Vec<_> = ds
            .iter()
            .filter(|d| d.severity() == Severity::Error)
            .map(|d| (d.code(), line_col(&src, d.span().start())))
            .collect();
        assert_eq!(got, want, "row: {name}; diags: {ds:?}");
    }
}

#[test]
fn for_over_move_only_iterator_and_move_sources_should_follow_rules() {
    let cases = [
        (
            "move array with move-only elements",
            "fn main() {\n    let files = [File(fd: 1)]\n    for f in move files { print(f.fd) }\n}",
            vec![(Code::CannotMove, (move_iter_line(3), 14))],
        ),
        (
            "move move-only iterable",
            "fn main() {\n    let bag = Bag(count: 2)\n    for x in move bag { print(x) }\n}",
            vec![(Code::CannotMove, (move_iter_line(3), 14))],
        ),
        (
            "move copyable iterable",
            "fn main() {\n    let bag = CopyBag(count: 2)\n    for x in move bag { print(x) }\n}",
            vec![(Code::CannotMove, (move_iter_line(3), 14))],
        ),
        (
            "move temporary move-only iterator",
            "fn main() {\n    for s in move open_lines() {}\n}",
            vec![(Code::CannotMove, (move_iter_line(2), 19))],
        ),
        (
            "move temporary copyable iterator",
            "fn main() {\n    for x in move (0..3) {}\n}",
            vec![(Code::CannotMove, (move_iter_line(2), 19))],
        ),
        (
            "bare move-only iterable stays live",
            "fn main() {\n    let bag = Bag(count: 2)\n    for x in bag { print(x) }\n    print(bag.count)\n}",
            vec![],
        ),
        (
            "bare temporary move-only iterator moves automatically",
            "fn main() {\n    for s in open_lines() { print(s) }\n}",
            vec![],
        ),
    ];
    for (name, body, want) in cases {
        let src = format!("{MOVE_ONLY_ITER_PRELUDE}\n{body}\n");
        let ds = diags(&src);
        let got: Vec<_> = ds
            .iter()
            .filter(|d| d.severity() == Severity::Error)
            .map(|d| (d.code(), line_col(&src, d.span().start())))
            .collect();
        assert_eq!(got, want, "row: {name}; diags: {ds:?}");
    }
}

#[test]
fn for_over_generic_move_only_iterator_should_require_move() {
    let plain_src = "\
fn drain<I: NoCopy & Iterator<Item = i64>>(it: I) {
    for x in it { print(x) }
}
fn main() {}
";
    codes(plain_src, &[(Code::CannotMove, (2, 14))]);

    let move_param_src = "\
fn drain<I: NoCopy & Iterator<Item = i64>>(move it: I) {
    for x in it { print(x) }
}
fn main() {}
";
    codes(move_param_src, &[(Code::MoveRequired, (2, 14))]);

    let moved_src = "\
fn drain<I: NoCopy & Iterator<Item = i64>>(move it: I) {
    for x in move it { print(x) }
}
fn main() {}
";
    clean(moved_src);
}

#[test]
fn open_receivers_and_for_sources_should_preserve_inference() {
    let optional_open = "\
fn main() {
    let x = None
    for y in x { print(y) }
}
";
    codes(optional_open, &[(Code::MayBeNone, (3, 14))]);

    let struct_open = "\
struct Box<T> {
    v: T
}

fn main() {
    let b = Box(v: 1)
    for x in b { print(x) }
}
";
    codes(struct_open, &[(Code::ForNeedsArray, (7, 14))]);

    let int_open = "\
fn main() {
    let n = 3
    for x in n { print(x) }
}
";
    let ds = diags(int_open);
    let [d] = ds.as_slice() else {
        panic!("expected one diagnostic: {ds:?}");
    };
    assert_eq!(d.code(), Code::ForNeedsArray);
    assert_eq!(line_col(int_open, d.span().start()), (3, 14));
    assert!(!d.fixes().is_empty(), "expected 0.. fix: {d:?}");
    assert_eq!(d.fixes()[0].edits()[0].replacement(), "0..");

    let iter_fixes_array = "\
fn main() {
    let xs = [1, 2]
    for x in xs.iter() {
        let b: u8 = x
        print(b)
    }
}
";
    clean(iter_fixes_array);

    let array_fixes_iter = "\
fn main() {
    let ys = [1, 2]
    for y in ys.iter() {
        print(y)
    }
    let b: u8 = ys[0]
    print(b)
}
";
    clean(array_fixes_iter);

    let open_range_struct = "\
fn main() {
    let n = 3
    for x in Range(start: 0, end: n, inclusive: false, done: false) {
        print(x)
    }
}
";
    clean(open_range_struct);
}

#[test]
fn for_open_conditional_iter_should_reject_no_copy_when_settled() {
    let iterable_src = "\
struct File: NoCopy {
    fd: i64
}

struct Wrap<T: NoCopy> {
    v: T
}

extend<T> Wrap<T>: Iterable {
    type Item = i64
    type Iter = Range<i64>
    fn iter(self) -> Range<i64> {
        0..1
    }
}

fn main() {
    let mut w = Wrap(v: None)
    let mut i = 0
    while i < 2 {
        for x in w {
            print(x)
        }
        w = Wrap(v: Some(File(fd: 7)))
        i += 1
    }
}
";
    let iterable_ds = diags(iterable_src);
    assert!(
        iterable_ds
            .iter()
            .any(|d| d.severity() == Severity::Error && d.code() == Code::NotConform),
        "expected NotConform on conditional Iterable settling to NoCopy: {iterable_ds:?}"
    );

    let iterator_src = "\
struct File: NoCopy {
    fd: i64
}

struct Wrap<T: NoCopy> {
    v: T
}

extend<T> Wrap<T>: Iterator {
    type Item = i64
    fn next(mut self) -> i64? {
        None
    }
}

fn main() {
    let mut w = Wrap(v: None)
    let mut i = 0
    while i < 2 {
        for x in move w {
            print(x)
        }
        w = Wrap(v: Some(File(fd: 7)))
        i += 1
    }
}
";
    let iterator_ds = diags(iterator_src);
    assert!(
        iterator_ds
            .iter()
            .any(|d| d.severity() == Severity::Error && d.code() == Code::NotConform),
        "expected NotConform on conditional Iterator settling to NoCopy: {iterator_ds:?}"
    );
}

#[test]
fn for_open_shared_dag_iterator_should_check_linearly() {
    use std::fmt::Write as _;
    let mut src = String::from(
        "\
struct File: NoCopy {
    fd: i64
}

struct Pair<A, B>: Iterator {
    type Item = i64
    a: A
    b: B

    fn next(mut self) -> i64? {
        None
    }
}

type P0<T> = T
",
    );
    let depth = 22usize;
    for k in 1..=depth {
        let _ = writeln!(src, "type P{k}<T> = Pair<P{}<T>, P{}<T>>", k - 1, k - 1);
    }
    let _ = write!(
        src,
        "\
fn mk<T>(x: T) -> P{depth}<T> {{
    panic(\"x\")
}}

fn main() {{
    let v = 1
    let p = mk(v)
    for x in p {{
        print(x)
    }}
}}
"
    );
    let before = crate::check::enums::TYPE_WALK_STEPS.get();
    drop(diags(&src));
    let steps = crate::check::enums::TYPE_WALK_STEPS.get() - before;
    assert!(
        steps < 10_000,
        "open shared-DAG iterator should stay linear, took {steps} TYPE_WALK_STEPS"
    );
}

#[test]
fn for_move_on_temporary_iterable_should_be_rejected() {
    let arr_src = "\
fn make() -> [i64] {
    [1, 2]
}

fn main() {
    for x in move make() {
        print(x)
    }
}
";
    let arr_codes: Vec<_> = diags(arr_src).into_iter().map(|d| d.code()).collect();
    assert!(arr_codes.contains(&Code::CannotMove), "{arr_codes:?}");

    let bag_src = "\
struct Bag: Iterable {
    type Item = i64
    type Iter = Range<i64>
    n: i64
    fn iter(self) -> Range<i64> {
        0..self.n
    }
}

fn make_bag() -> Bag {
    Bag(n: 2)
}

fn main() {
    for x in move make_bag() {
        print(x)
    }
}
";
    let bag_codes: Vec<_> = diags(bag_src).into_iter().map(|d| d.code()).collect();
    assert!(bag_codes.contains(&Code::CannotMove), "{bag_codes:?}");
}

#[test]
fn for_on_moved_iterator_should_report_use_after_move() {
    let src = "\
struct Counter: Iterator, NoCopy {
    type Item = i64
    n: i64

    fn next(mut self) -> i64? {
        None
    }
}

fn main() {
    let c = Counter(n: 0)
    for x in move c {
        print(x)
    }
    for y in c {
        print(y)
    }
}
";
    let codes: Vec<_> = diags(src).into_iter().map(|d| d.code()).collect();
    assert!(codes.contains(&Code::UseAfterMove), "{codes:?}");
}

#[test]
fn range_slice_on_move_only_array_should_be_rejected() {
    let src = "\
struct File: NoCopy {
    fd: i64
}

fn main() {
    let files = [File(fd: 1), File(fd: 2)]
    let r = 0..1
    let _ = files[r]
}
";
    let codes: Vec<_> = diags(src).into_iter().map(|d| d.code()).collect();
    assert_eq!(codes, [Code::MoveOnlyNeedsCopy]);
}

#[test]
fn move_on_generated_iter_should_be_rejected() {
    let for_src = "\
fn main() {
    let r = 0..3
    for _ in move r.iter() {}
}
";
    let for_codes: Vec<_> = diags(for_src).into_iter().map(|d| d.code()).collect();
    assert!(for_codes.contains(&Code::CannotMove), "{for_codes:?}");

    let let_src = "\
fn main() {
    let r = 0..3
    let x = move r.iter()
    print(r)
    print(x)
}
";
    let let_codes: Vec<_> = diags(let_src).into_iter().map(|d| d.code()).collect();
    assert_eq!(let_codes, [Code::CannotMove]);
}

#[test]
fn user_extend_on_range_should_report_conforms_twice() {
    let display_src = "\
struct Pt { x: i64 }
extend Range<Pt>: Display {
    fn to_string(self) -> string { \"pts\" }
}
fn main() {
    print(\"x\")
}
";
    let (_, ds) = checked_with(PRELUDE_SOURCE, display_src);
    let found: Vec<_> = ds.iter().map(Diagnostic::code).collect();
    assert_eq!(found, [Code::ConformsTwice]);
    assert!(ds.iter().all(|d| !d.span().in_prelude()));

    let iter_src = "\
extend Range<i64>: Iterator {
    type Item = i64
    fn next(mut self) -> i64? { None }
}
fn main() {}
";
    let (_, ds) = checked_with(PRELUDE_SOURCE, iter_src);
    let found: Vec<_> = ds.iter().map(Diagnostic::code).collect();
    assert_eq!(found, [Code::ConformsTwice]);
    assert!(ds.iter().all(|d| !d.span().in_prelude()));
}

#[test]
fn range_conflicting_with_prelude_iterator_should_be_defined_twice() {
    let iterable_src = "\
extend Range<i64>: Iterable {
    type Item = i64
    type Iter = Range<i64>
    fn iter(self) -> Range<i64> { self }
}
fn main() {}
";
    let (_, ds) = checked_with(PRELUDE_SOURCE, iterable_src);
    let found: Vec<_> = ds.iter().map(Diagnostic::code).collect();
    assert_eq!(found, [Code::DefinedTwice]);
    assert!(ds.iter().all(|d| !d.span().in_prelude()));

    let method_src = "\
extend Range<i64> {
    fn iter(self) -> string { \"nope\" }
}
fn main() {}
";
    let (_, ds) = checked_with(PRELUDE_SOURCE, method_src);
    let found: Vec<_> = ds.iter().map(Diagnostic::code).collect();
    assert_eq!(found, [Code::DefinedTwice]);
    assert!(ds.iter().all(|d| !d.span().in_prelude()));
}

#[test]
fn generated_iter_on_move_only_iterator_should_report_move_only_needs_copy() {
    let src = "\
struct L: Iterator, NoCopy {
    type Item = i64
    fn next(mut self) -> i64? { None }
}
fn main() {
    let l = L()
    let _ = l.iter()
}
";
    let found: Vec<_> = diags(src).into_iter().map(|d| d.code()).collect();
    assert_eq!(found, [Code::MoveOnlyNeedsCopy]);
}

#[test]
fn plain_extend_on_range_naming_prelude_field_should_be_defined_twice() {
    let start_src = "\
extend Range<i64> {
    fn start(self) -> i64 { 0 }
}
fn main() {}
";
    let (_, ds) = checked_with(PRELUDE_SOURCE, start_src);
    let found: Vec<_> = ds.iter().map(Diagnostic::code).collect();
    assert_eq!(found, [Code::DefinedTwice]);
    assert!(ds.iter().all(|d| !d.span().in_prelude()));

    let done_src = "\
extend<T> Range<T> {
    fn done(self) -> bool { false }
}
fn main() {}
";
    let (_, ds) = checked_with(PRELUDE_SOURCE, done_src);
    let found: Vec<_> = ds.iter().map(Diagnostic::code).collect();
    assert_eq!(found, [Code::DefinedTwice]);
    assert!(ds.iter().all(|d| !d.span().in_prelude()));
}

#[test]
fn prelude_iterable_method_on_move_only_iterator_should_report_move_only_needs_copy() {
    let cases = [
        (
            "let mut local",
            "fn main() {\n    let mut lines = open_lines()\n    let _ = lines.count()\n}",
            (move_iter_line(3), 13),
            true,
        ),
        (
            "let local",
            "fn main() {\n    let lines = open_lines()\n    let _ = lines.count()\n}",
            (move_iter_line(3), 13),
            true,
        ),
        (
            "mut parameter",
            "fn read(mut lines: Lines) {\n    let _ = lines.count()\n}\nfn main() {}",
            (move_iter_line(2), 13),
            true,
        ),
        (
            "plain parameter",
            "fn read(lines: Lines) {\n    let _ = lines.count()\n}\nfn main() {}",
            (move_iter_line(2), 13),
            false,
        ),
        (
            "plain self",
            "extend Lines {\n    fn bad(self) -> i64 {\n        self.count()\n    }\n}\nfn main() {}",
            (move_iter_line(3), 9),
            false,
        ),
        (
            "temporary",
            "fn main() {\n    let _ = open_lines().count()\n}",
            (move_iter_line(2), 13),
            true,
        ),
    ];
    for (name, body, want_pos, want_help) in cases {
        let src = format!("{MOVE_ONLY_ITER_PRELUDE}\n{body}\n");
        let (_, ds) = checked_with(PRELUDE_SOURCE, &src);
        let errors: Vec<_> = ds
            .iter()
            .filter(|d| d.severity() == Severity::Error)
            .collect();
        let got: Vec<_> = errors
            .iter()
            .map(|d| (d.code(), line_col(&src, d.span().start())))
            .collect();
        assert_eq!(
            got,
            vec![(Code::MoveOnlyNeedsCopy, want_pos)],
            "row: {name}; diags: {ds:?}"
        );
        assert_eq!(
            errors[0].help().is_some(),
            want_help,
            "row: {name}; help presence mismatch: {:?}",
            errors[0]
        );
        assert!(ds.iter().all(|d| !d.span().in_prelude()), "row: {name}");
    }
}

#[test]
fn implied_iterable_should_resolve_count_on_iterator_bound() {
    let src = "\
fn total<I: Iterator>(it: I) -> i64 {
    it.count()
}

fn main() {
    print(total(0..3))
}
";
    let (_, ds) = checked_with(PRELUDE_SOURCE, src);
    assert!(ds.is_empty(), "{ds:?}");
}

#[test]
fn sum_should_cover_all_active_numbers_and_leave_non_sum_open() {
    for num in crate::number::NumberType::ACTIVE {
        let name = num.name();
        let src =
            format!("fn main() {{\n    let xs: [{name}] = []\n    let _: {name} = xs.sum()\n}}\n");
        let (_, ds) = checked_with(PRELUDE_SOURCE, &src);
        assert!(ds.is_empty(), "{name}: {ds:?}");
    }

    for (name, call) in [
        ("count", "xs.count()"),
        ("map", "xs.map(x => x).to_array()"),
        ("filter", "xs.filter(x => x == 1).to_array()"),
        ("take", "xs.take(1).to_array()"),
        ("take_while", "xs.take_while(x => x == 1).to_array()"),
        ("any", "xs.any(x => x == 1)"),
        ("all", "xs.all(x => x == 1)"),
        ("find", "xs.find(x => x == 1)"),
        ("fold", "xs.fold(0, (a, _) => a + 1)"),
        ("to_array", "xs.to_array()"),
    ] {
        let src = format!(
            "fn main() {{\n    let xs = [1, 2]\n    let _ = {call}\n    let b: u8 = xs[0]\n    print(b)\n}}\n"
        );
        let (_, ds) = checked_with(PRELUDE_SOURCE, &src);
        assert!(ds.is_empty(), "{name}: {ds:?}");
    }

    let filter_some_open = "\
fn main() {
    let xs: [i64?] = [Some(1), None]
    let _ = xs.filter_some().to_array()
}
";
    let (_, ds) = checked_with(PRELUDE_SOURCE, filter_some_open);
    assert!(ds.is_empty(), "{ds:?}");

    let filter_some_infer_open = "\
fn main() {
    let xs = [Some(1), None]
    let _ = xs.filter_some().to_array()
    let b: u8 = xs[0] ?? 0
    print(b)
}
";
    let (_, ds) = checked_with(PRELUDE_SOURCE, filter_some_infer_open);
    assert!(ds.is_empty(), "{ds:?}");

    let sum_defaults_int = "\
fn main() {
    let xs = [1, 2]
    let _ = xs.sum()
    let b: u8 = xs[0]
    print(b)
}
";
    let (_, ds) = checked_with(PRELUDE_SOURCE, sum_defaults_int);
    assert_eq!(
        ds.iter().map(Diagnostic::code).collect::<Vec<_>>(),
        vec![Code::Mismatch],
        "{ds:?}"
    );

    let sum_defaults_float = "\
fn main() {
    let xs = [1.0, 2.0]
    let _ = xs.sum()
    let b: f32 = xs[0]
    print(b)
}
";
    let (_, ds) = checked_with(PRELUDE_SOURCE, sum_defaults_float);
    assert_eq!(
        ds.iter().map(Diagnostic::code).collect::<Vec<_>>(),
        vec![Code::Mismatch],
        "{ds:?}"
    );
}

#[test]
fn filter_some_on_non_optional_elements_should_report_no_member() {
    for (name, call) in [
        ("array", "[1, 2].filter_some()"),
        ("array iter", "[1, 2].iter().filter_some()"),
    ] {
        let src = format!("fn main() {{\n    let _ = {call}\n}}\n");
        let (_, ds) = checked_with(PRELUDE_SOURCE, &src);
        assert_eq!(
            ds.iter().map(Diagnostic::code).collect::<Vec<_>>(),
            vec![Code::NoMember],
            "{name}: {ds:?}"
        );
    }
}

#[test]
fn sum_function_form_on_numeric_array_should_report_method_as_function() {
    let src = "\
fn main() {
    let xs: [i64] = [1, 2]
    let _ = sum(xs)
}
";
    let (_, ds) = checked_with(PRELUDE_SOURCE, src);
    assert_eq!(
        ds.iter().map(Diagnostic::code).collect::<Vec<_>>(),
        vec![Code::MethodAsFunction],
        "{ds:?}"
    );
}

#[test]
fn move_only_array_should_reject_iterable_methods_without_panic_or_false_suggestion() {
    let cases = [
        (
            "move-only count",
            "struct File: NoCopy {\n    fd: i64\n}\nfn main() {\n    let files = [File(fd: 1)]\n    let _ = files.count()\n}\n",
            Code::NoMember,
        ),
        (
            "optional move-only filter_some",
            "struct File: NoCopy {\n    fd: i64\n}\nfn main() {\n    let files: [File?] = [File(fd: 1)]\n    let _ = files.filter_some()\n}\n",
            Code::NoMember,
        ),
        (
            "generic NoCopy array count",
            "fn g<T: NoCopy>(xs: [T]) {\n    let _ = xs.count()\n}\nfn main() {}\n",
            Code::NoMember,
        ),
    ];
    for (name, src, want) in cases {
        let (_, ds) = checked_with(PRELUDE_SOURCE, src);
        let errors: Vec<_> = ds
            .iter()
            .filter(|d| d.severity() == Severity::Error)
            .map(Diagnostic::code)
            .collect();
        assert_eq!(errors, vec![want], "row: {name}; diags: {ds:?}");
    }

    let typo_src = "struct File: NoCopy {\n    fd: i64\n}\nfn main() {\n    let files = [File(fd: 1)]\n    let _ = files.coun()\n}\n";
    let (_, ds) = checked_with(PRELUDE_SOURCE, typo_src);
    let err = ds
        .iter()
        .find(|d| d.severity() == Severity::Error)
        .expect("should report NoMember for files.coun()");
    assert_eq!(err.code(), Code::NoMember, "{ds:?}");
    assert!(
        err.fixes().is_empty() && err.help().is_none(),
        "move-only array typo should not suggest `count`: {err:?}"
    );
}

#[test]
fn prelude_name_steps_should_scale_linearly_with_user_interface_extensions() {
    let measure = |n: usize| {
        let mut src = String::from("interface I {}\n");
        for i in 0..n {
            use std::fmt::Write;
            writeln!(
                src,
                "extend I {{\n    fn ext_{i}(self) -> i64 {{ {i} }}\n}}"
            )
            .expect("writing to String should succeed");
        }
        src.push_str("fn main() {\n    let xs: [i64] = [1]\n");
        for i in 0..n {
            use std::fmt::Write;
            writeln!(src, "    let _ = xs.missing_{i}()")
                .expect("writing to String should succeed");
        }
        src.push_str("}\n");
        PRELUDE_NAME_STEPS.set(0);
        let (_, ds) = checked_with(PRELUDE_SOURCE, &src);
        assert_eq!(ds.len(), n, "each missing call should report NoMember");
        PRELUDE_NAME_STEPS.get()
    };
    let s1 = measure(20);
    let s2 = measure(40);
    let per_call_1 = s1 / 20;
    let per_call_2 = s2 / 40;
    assert_eq!(
        per_call_1, per_call_2,
        "steps per lookup should stay constant (s1={s1}, s2={s2})"
    );
}

#[test]
fn move_only_optional_iterator_should_omit_help_and_suppress_e0062() {
    let opt_prelude =
        format!("{MOVE_ONLY_ITER_PRELUDE}\nfn opt_lines() -> Lines? {{\n    open_lines()\n}}\n");
    let cases = [
        (
            "safe chain on let mut optional",
            "fn main() {\n    let mut m = opt_lines()\n    let _ = m?.count()\n}\n",
        ),
        (
            "plain dot on let optional",
            "fn main() {\n    let maybe = opt_lines()\n    let _ = maybe.count()\n}\n",
        ),
    ];
    for (name, body) in cases {
        let src = format!("{opt_prelude}{body}");
        let (_, ds) = checked_with(PRELUDE_SOURCE, &src);
        let errors: Vec<_> = ds
            .iter()
            .filter(|d| d.severity() == Severity::Error)
            .collect();
        assert_eq!(
            errors.iter().map(|d| d.code()).collect::<Vec<_>>(),
            vec![Code::MoveOnlyNeedsCopy],
            "row: {name}; diags: {ds:?}"
        );
        assert!(
            errors[0].help().is_none(),
            "row: {name}; optional receiver should omit help: {:?}",
            errors[0]
        );
    }
}

#[test]
fn bounded_iterable_and_iterator_should_report_e0069_and_e0187() {
    let cases = [
        (
            "Iterable<Item = string> sum",
            "fn f<S: Iterable<Item = string>>(s: S) {\n    let _ = s.sum()\n}\nfn main() {}\n",
            Code::SumNeedsNumbers,
        ),
        (
            "Iterator<Item = string> sum",
            "fn g<I: Iterator<Item = string>>(it: I) {\n    let _ = it.sum()\n}\nfn main() {}\n",
            Code::SumNeedsNumbers,
        ),
        (
            "unconstrained Iterable sum",
            "fn h<S: Iterable>(s: S) {\n    let _ = s.sum()\n}\nfn main() {}\n",
            Code::SumNeedsNumbers,
        ),
        (
            "NoCopy Iterator count",
            "fn k<I: NoCopy & Iterator>(it: I) {\n    let _ = it.count()\n}\nfn main() {}\n",
            Code::MoveOnlyNeedsCopy,
        ),
    ];
    for (name, src, want) in cases {
        let (_, ds) = checked_with(PRELUDE_SOURCE, src);
        let errors: Vec<_> = ds
            .iter()
            .filter(|d| d.severity() == Severity::Error)
            .map(Diagnostic::code)
            .collect();
        assert_eq!(errors, vec![want], "row: {name}; diags: {ds:?}");
    }
}

#[test]
fn unused_lazy_iterator_and_unit_map_should_emit_lazy_w0004() {
    let cases = [
        (
            "filter",
            "fn main() {\n    let xs: [i64] = [1, 2]\n    xs.filter(x => x > 0)\n}\n",
            vec![1],
        ),
        (
            "map returning unit",
            "fn main() {\n    let xs: [i64] = [1, 2]\n    xs.map(x => print(x))\n}\n",
            vec![2],
        ),
        (
            "array iter",
            "fn main() {\n    let xs = [1]\n    xs.iter()\n}\n",
            vec![1],
        ),
        (
            "deferred open-type map",
            "fn main() {\n    let xs = [1]\n    xs.map(x => x)\n}\n",
            vec![1],
        ),
        (
            "deferred open-type unit map",
            "fn main() {\n    let xs = [1]\n    xs.map(x => print(x))\n}\n",
            vec![2],
        ),
        (
            "take",
            "fn main() {\n    let xs: [i64] = [1, 2]\n    xs.take(1)\n}\n",
            vec![1],
        ),
        (
            "take_while",
            "fn main() {\n    let xs: [i64] = [1, 2]\n    xs.take_while(x => x > 0)\n}\n",
            vec![1],
        ),
        (
            "filter_some",
            "fn main() {\n    let xs: [i64?] = [Some(1), None]\n    xs.filter_some()\n}\n",
            vec![1],
        ),
        (
            "filter_some on unit optional",
            "fn main() {\n    let xs: [unit?] = [None]\n    xs.filter_some()\n}\n",
            vec![2],
        ),
        (
            "array iter on unit array",
            "fn main() {\n    let xs: [unit] = []\n    xs.iter()\n}\n",
            vec![2],
        ),
        (
            "mixed branch if with one lazy branch",
            "fn main() {\n    let c = true\n    let xs: [i64] = [1, 2]\n    let it = xs.filter(x => x > 0)\n    if c {\n        xs.filter(x => x < 0)\n    } else {\n        it\n    }\n}\n",
            vec![1, 0],
        ),
    ];
    for (name, src, want_notes) in cases {
        let (_, ds) = checked_with(PRELUDE_SOURCE, src);
        let got_notes: Vec<_> = ds
            .iter()
            .filter(|d| d.code() == Code::UnusedValue)
            .map(|d| d.notes().len())
            .collect();
        assert_eq!(ds.len(), want_notes.len(), "row: {name}; diags: {ds:?}");
        assert_eq!(got_notes, want_notes, "row: {name}; diags: {ds:?}");
        assert!(
            ds.iter().all(|d| d.help().is_some()),
            "row: {name}; expected help: {ds:?}"
        );
        assert!(
            ds.iter().all(|d| d.fixes().is_empty()),
            "row: {name}; lazy statement should omit fixes: {ds:?}"
        );
        assert!(
            ds.iter().all(|d| !d.span().in_prelude()),
            "row: {name}; diagnostic should not point into prelude: {ds:?}"
        );
    }
}

#[test]
fn eager_method_returning_iterator_should_keep_plain_w0004() {
    let cases = [
        (
            "find returning range",
            "fn main() {\n    let rs = [0..2, 2..4]\n    rs.find(_ => true)\n}\n",
        ),
        (
            "fold returning array iterator",
            "fn main() {\n    let xs: [i64] = [1, 2]\n    xs.fold(xs.iter(), (a, _) => a)\n}\n",
        ),
        (
            "exchange returning array iterator",
            "fn main() {\n    let xs: [i64] = [1]\n    let ys: [i64] = [2]\n    let mut it = xs.iter()\n    exchange(mut it, ys.iter())\n    print(it.count())\n}\n",
        ),
        ("range literal", "fn main() {\n    0..3\n}\n"),
        (
            "user iterator constructor",
            "struct Fib: Iterator {\n    type Item = i64\n    a: i64\n    b: i64\n    fn next(mut self) -> i64? {\n        let out = self.a\n        self.a = self.b\n        self.b = out + self.b\n        Some(out)\n    }\n}\nfn main() {\n    Fib(a: 0, b: 1)\n}\n",
        ),
        (
            "generated iter on range",
            "fn main() {\n    let r = 0..3\n    r.iter()\n}\n",
        ),
        (
            "user iterable iter",
            "struct Bag: Iterable {\n    type Item = i64\n    type Iter = Range<i64>\n    n: i64\n    fn iter(self) -> Range<i64> {\n        0..self.n\n    }\n}\nfn main() {\n    let b = Bag(n: 2)\n    b.iter()\n}\n",
        ),
    ];
    for (name, src) in cases {
        let (_, ds) = checked_with(PRELUDE_SOURCE, src);
        let [d] = ds.as_slice() else {
            panic!("row: {name}; expected one diagnostic: {ds:?}");
        };
        assert_eq!(d.code(), Code::UnusedValue, "row: {name}; {ds:?}");
        assert!(d.notes().is_empty(), "row: {name}; {ds:?}");
        assert!(!d.fixes().is_empty(), "row: {name}; expected fix: {ds:?}");
        assert!(
            !d.span().in_prelude(),
            "row: {name}; diagnostic should not point into prelude: {ds:?}"
        );
    }
}

#[test]
fn mismatch_iterator_help_should_apply_only_to_top_level_distinct_iterators() {
    let cases = [
        (
            "filter and map with equal shown name",
            "fn main() {\n    let xs = [1, 2]\n    let mut it = xs.filter(x => x > 0)\n    it = xs.map(x => x)\n    print(it.count())\n}\n",
            true,
        ),
        (
            "two map iterators with different inner iterators",
            "fn main() {\n    let xs = [1, 2]\n    let mut it = xs.map(x => x)\n    it = xs.filter(x => x > 0).map(x => x)\n    print(it.count())\n}\n",
            true,
        ),
        (
            "nested iterator arrays with equal shown name",
            "fn main() {\n    let xs = [1, 2]\n    let mut a = [xs.filter(x => x > 0)]\n    let b = [xs.map(x => x)]\n    a = b\n    print(a.len())\n}\n",
            false,
        ),
        (
            "nested iterator optionals with equal shown name",
            "fn main() {\n    let xs = [1, 2]\n    let mut o = Some(xs.filter(x => x > 0))\n    let o2 = Some(xs.map(x => x))\n    o = o2\n    print(o != None)\n}\n",
            false,
        ),
        (
            "directed if mismatch with equal shown iterator name",
            "fn main() {\n    let xs: [i64] = [1, 2, 3]\n    let c = true\n    let mut it = xs.filter(x => x > 0)\n    it = if c {\n        xs.filter(x => x < 0)\n    } else {\n        xs.map(x => x)\n    }\n    print(it.count())\n}\n",
            true,
        ),
        (
            "distinct iterators with different shown element types",
            "fn main() {\n    let xs = [1, 2]\n    let mut it = xs.filter(x => x > 0)\n    it = xs.map(x => \"{x}\")\n    print(it.count())\n}\n",
            false,
        ),
        (
            "non-iterator mismatch",
            "fn main() {\n    let xs = [1, 2]\n    let mut n: i64 = 0\n    n = xs.filter(x => x > 0)\n    print(n)\n}\n",
            false,
        ),
    ];
    for (name, src, want_help) in cases {
        let (_, ds) = checked_with(PRELUDE_SOURCE, src);
        let [d] = ds.as_slice() else {
            panic!("row: {name}; expected one diagnostic: {ds:?}");
        };
        assert_eq!(d.code(), Code::Mismatch, "row: {name}; {ds:?}");
        assert_eq!(d.help().is_some(), want_help, "row: {name}; {ds:?}");
        assert!(
            !d.span().in_prelude(),
            "row: {name}; diagnostic should not point into prelude: {ds:?}"
        );
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "inline table holds five self-contained iterator and iterable field cases"
)]
fn function_field_on_iterator_or_iterable_should_beat_missing_extension_fallback() {
    let cases = [
        (
            "copyable Iterator with sum field",
            "\
struct Words: Iterator {
    type Item = string
    left: i64
    sum: () -> i64
    fn next(mut self) -> string? {
        if self.left == 0 { return None }
        self.left -= 1
        \"a\"
    }
}
fn five() -> i64 { 5 }
fn main() {
    let w = Words(left: 1, sum: five)
    print(w.sum())
}
",
        ),
        (
            "move-only Iterator with count field",
            "\
struct Lines: NoCopy, Iterator {
    type Item = string
    left: i64
    count: () -> i64
    fn next(mut self) -> string? {
        if self.left == 0 { return None }
        self.left -= 1
        \"a\"
    }
}
fn five() -> i64 { 5 }
fn main() {
    let w = Lines(left: 1, count: five)
    print(w.count())
}
",
        ),
        (
            "Iterable struct with sum field",
            "\
struct Words: Iterator {
    type Item = string
    left: i64
    fn next(mut self) -> string? {
        if self.left == 0 { return None }
        self.left -= 1
        \"a\"
    }
}
struct WordBag: Iterable {
    type Item = string
    type Iter = Words
    sum: () -> i64
    fn iter(self) -> Words { Words(left: 1) }
}
fn five() -> i64 { 5 }
fn main() {
    let b = WordBag(sum: five)
    print(b.sum())
}
",
        ),
        (
            "move-only Iterable struct with count field",
            "\
struct Words: Iterator {
    type Item = string
    left: i64
    fn next(mut self) -> string? {
        if self.left == 0 { return None }
        self.left -= 1
        \"a\"
    }
}
struct WordBag: NoCopy, Iterable {
    type Item = string
    type Iter = Words
    count: () -> i64
    fn iter(self) -> Words { Words(left: 1) }
}
fn five() -> i64 { 5 }
fn main() {
    let b = WordBag(count: five)
    print(b.count())
}
",
        ),
        (
            "move-only Iterable struct with sum field",
            "\
struct NumBag: NoCopy, Iterable {
    type Item = i64
    type Iter = Range<i64>
    sum: () -> i64
    fn iter(self) -> Range<i64> { 0..1 }
}
fn five() -> i64 { 5 }
fn main() {
    let b = NumBag(sum: five)
    print(b.sum())
}
",
        ),
        (
            "generic move-only Iterable struct with open type arg and count field",
            "\
struct Bag<T>: NoCopy, Iterable {
    type Item = i64
    type Iter = Range<i64>
    count: () -> i64
    tag: T?
    fn iter(self) -> Range<i64> { 0..1 }
}
fn five() -> i64 { 5 }
fn use_i64(b: Bag<i64>) { print(b.tag ?? 0) }
fn main() {
    let b = Bag(count: five, tag: None)
    print(b.count())
    use_i64(b)
}
",
        ),
    ];
    for (name, src) in cases {
        let (_, ds) = checked_with(PRELUDE_SOURCE, src);
        assert!(ds.is_empty(), "row: {name}; diags: {ds:?}");
    }
}

#[test]
fn open_move_only_iterable_without_field_should_still_report_move_only_needs_copy() {
    let src = "\
struct Bag<T>: NoCopy, Iterable {
    type Item = i64
    type Iter = Range<i64>
    tag: T?
    fn iter(self) -> Range<i64> { 0..1 }
}
fn use_i64(b: Bag<i64>) { print(b.tag ?? 0) }
fn main() {
    let b = Bag(tag: None)
    print(b.count())
    use_i64(b)
}
";
    let (_, ds) = checked_with(PRELUDE_SOURCE, src);
    let found: Vec<_> = ds.iter().map(Diagnostic::code).collect();
    assert_eq!(found, [Code::MoveOnlyNeedsCopy], "{ds:?}");
}

#[test]
fn undirected_join_mismatch_iterator_help_should_fire_for_distinct_iterators() {
    let cases = [
        (
            "if with filter and map",
            "fn main() {\n    let xs = [1, 2]\n    let c = true\n    let it = if c { xs.filter(x => x > 0) } else { xs.map(x => x) }\n    print(it.count())\n}\n",
        ),
        (
            "array with filter and map",
            "fn main() {\n    let xs = [1, 2]\n    let a = [xs.filter(x => x > 0), xs.map(x => x)]\n    print(a.len())\n}\n",
        ),
    ];
    for (name, src) in cases {
        let (_, ds) = checked_with(PRELUDE_SOURCE, src);
        let [d] = ds.as_slice() else {
            panic!("row: {name}; expected one diagnostic: {ds:?}");
        };
        assert_eq!(d.code(), Code::Mismatch, "row: {name}; {ds:?}");
        assert!(d.help().is_some(), "row: {name}; {ds:?}");
        assert!(
            !d.span().in_prelude(),
            "row: {name}; diagnostic should not point into prelude: {ds:?}"
        );
    }
}

#[test]
fn for_iter_move_then_jump_should_not_report_use_after_move() {
    let header = "\
struct Docs: Iterator {
    type Item = string
    left: i64
    fn next(mut self) -> string? {
        if self.left == 0 { return None }
        self.left -= 1
        \"hi\"
    }
}
struct Bag: Iterable {
    type Item = string
    type Iter = Docs
    fn iter(self) -> Docs { Docs(left: 2) }
}
fn take(move s: string) {
    print(s)
}
";
    let cases = [
        (
            "move then continue",
            "fn main() {\n    let bag = Bag()\n    for s in bag {\n        if s == \"hi\" { take(move s); continue }\n        take(move s)\n    }\n}\n",
        ),
        (
            "move then break in nested loop",
            "fn main() {\n    let bag = Bag()\n    for _ in 0..2 {\n        for s in bag {\n            take(move s)\n            break\n        }\n    }\n}\n",
        ),
        (
            "move then continue outer loop",
            "fn main() {\n    let bag = Bag()\n    outer: for _ in 0..2 {\n        for s in bag {\n            take(move s)\n            continue outer\n        }\n    }\n}\n",
        ),
    ];
    for (name, body) in cases {
        let src = format!("{header}{body}");
        let (_, ds) = checked_with(PRELUDE_SOURCE, &src);
        assert!(ds.is_empty(), "row: {name}; diags: {ds:?}");
    }
}
