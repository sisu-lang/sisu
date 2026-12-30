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
