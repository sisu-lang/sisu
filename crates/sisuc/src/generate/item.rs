//! The program and its items: `const`s, functions, and `main`.

use std::fmt::Write as _;

use rustc_hash::{FxHashMap, FxHashSet};

use super::expr::{CHARS, OPS, arithmetic_value};
use super::scope::{
    Adds, Alias, Const, Cycle, Enum, Field, Func, MAX_MUT_LEN, Struct, Ty, Var, Variant, Wrap,
};
use super::stmt::{GROW, Jumps, MUT_FUEL};
use super::writer::Piece;
use super::{Answer, BoundSite, Cost, DEPTHS, Gen, Known, MAX_NESTING, MAX_SIZE, NO_BOUND};
use crate::number::{FloatType, IntType, NumberType};

/// The most items before `main`.
const MAX_ITEMS: usize = 8;
/// The most parameters a function takes after `depth`.
const MAX_PARAMS: usize = 3;
/// The most functions with `mut` parameters.
const MAX_MUT_FUNCTIONS: usize = 2;
/// The most lines of stdin.
const MAX_LINES: usize = 4;
/// The sizes a function's `string` parameter or result may have.
const SIZES: [u64; 3] = [0, 16, 100];
/// The most fields of a class, and of a variant.
pub(crate) const MAX_FIELDS: usize = 3;
/// The most classes and enums a program declares.
const MAX_TYPES: usize = 3;
/// The most type aliases a program declares.
pub(crate) const MAX_ALIASES: usize = 3;
/// The most methods of a class.
const MAX_METHODS: usize = 2;
/// The most interfaces a program declares, and the most requirements of one.
pub(crate) const MAX_INTERFACES: usize = 3;
pub(crate) const MAX_REQUIREMENTS: usize = 2;
/// What a function or a method takes as `mut`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Takes {
    /// Nothing: a method has plain `self`.
    Nothing,
    /// A `mut` first parameter, and each later one now and then: at most `MAX_PARAMS`.
    Params,
    /// `mut self`, and nothing more.
    SelfAlone,
    /// `mut self`, and one `mut` first parameter. With the receiver, that is two `mut` slots.
    SelfAndParam,
}

impl Takes {
    /// Whether a method takes `mut self`.
    fn receiver(self) -> bool {
        matches!(self, Takes::SelfAlone | Takes::SelfAndParam)
    }

    /// The most `mut` parameters after `self`.
    fn most_params(self) -> usize {
        match self {
            Takes::Nothing | Takes::SelfAlone => 0,
            Takes::Params => MAX_PARAMS,
            Takes::SelfAndParam => 1,
        }
    }
}

/// The most variants of an enum.
const MAX_VARIANTS: usize = 4;
/// The room a field of a size has beyond its floor.
const CAPS: [u64; 3] = [0, 8, 32];
/// The most size of a class object, or of an enum's first variant: a few of them still fit
/// an array.
pub(crate) const MOST: u64 = 100;

/// The most known sites of a program, and the most `let`s of a known function (decision 3).
pub(crate) const MAX_KNOWN: usize = 3;
const MAX_STEPS: usize = 3;

#[cfg(test)]
thread_local! {
    /// On this thread: how many requirement types were asked for, how many were built, how many
    /// of those were a declared type, and for how many asks `default` was called.
    pub(super) static REQUIREMENT_TYPES: std::cell::Cell<[usize; 4]> =
        const { std::cell::Cell::new([0; 4]) };
    /// How many times `default` has run on this thread, with its recursion.
    pub(super) static DEFAULT_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A known site (decision 3): a function `k<n>` of straight-line integer arithmetic over its two
/// parameters, a call of it on literals, and what the call gives, worked out here.
struct KnownSite {
    marker: String,
    function: String,
    call: String,
    answer: Result<i128, &'static str>,
}

/// The statements of `shapes`, and the bound sites in them.
#[derive(Default)]
struct Calls {
    lines: Vec<String>,
    /// The line each site is in, and the site, whose `at` is in that line.
    sites: Vec<(usize, BoundSite)>,
    /// The lines that the marked statements print when `shapes` runs to its end, in order.
    expected: Vec<String>,
    /// The lines that `gap_forms` wrote. They hold no bound site.
    gap: std::ops::Range<usize>,
    /// Line index and local span of the `Kind::UseAfterMove` mutation site.
    move_mistake: Option<(usize, std::ops::Range<usize>)>,
    /// How many marked statements the interface calls have so far: the next is `@d<marks>`.
    marks: usize,
    /// The values of the methods that meet the requirements of the interfaces.
    values: Values,
    /// The enum and the requirement of each method that takes `mut self`: it writes the variant
    /// `B`, so a call on a value `A` changes it.
    mutating: FxHashSet<(String, String)>,
}

impl Calls {
    fn push(&mut self, line: impl Into<String>) {
        self.lines.push(line.into());
    }

    fn extend(&mut self, lines: impl IntoIterator<Item = String>) {
        self.lines.extend(lines);
    }

    /// Whether a method of the enum `ty` that takes `mut self` meets one of `requirements`.
    fn changes<'a>(
        &self,
        ty: &str,
        requirements: impl IntoIterator<Item = &'a Requirement>,
    ) -> bool {
        (requirements.into_iter())
            .any(|r| r.mut_self && self.mutating.contains(&(ty.to_string(), r.name.clone())))
    }

    /// The line that a statement `@d<n>` prints, which tells whether a value that was `A` is
    /// still `A`: `false` when `changed`, as a method that takes `mut self` wrote the variant `B`
    /// into it. A call that loses the store-back prints `true` instead.
    fn expect_kept(&mut self, n: usize, changed: bool) {
        self.expected.push(format!("@d{n} {}", !changed));
    }

    /// The text before and after the argument of a call of the generic function `callee`, whose
    /// text after the argument is `tail`. A function `gives` its argument back when it calls a
    /// requirement with `mut self`. Then its result is read. An enum value `ty.A` goes into a
    /// printed line `@d<n>` that tells whether it is still `A` (`expect_kept` has the line). The
    /// result of any other value is dropped. Gives the number `n` for an enum.
    fn around(
        &mut self,
        (callee, tail): (&str, &str),
        gives: bool,
        ty: &str,
    ) -> (String, String, Option<usize>) {
        match (gives, ty.starts_with('N')) {
            (false, _) => (callee.to_string(), tail.to_string(), None),
            (true, false) => (format!("let _ = {callee}"), tail.to_string(), None),
            (true, true) => {
                let n = take(&mut self.marks);
                (
                    format!("print(\"@d{n} {{{callee}"),
                    format!("{tail} == {ty}.A}}\")"),
                    Some(n),
                )
            }
        }
    }

    /// The statement or call that `shapes` runs next makes the marked statements `marks` print,
    /// with the results of the methods of `ty`.
    fn runs(&mut self, marks: &[Marked], ty: &str) {
        let Calls {
            expected, values, ..
        } = self;
        expected.extend(marks.iter().map(|mark| values.line(ty, mark)));
    }

    /// The statement `before`, `arg` and `after`, where `arg` is a bound site: the first argument
    /// of a call that no other argument precedes to name the parameter. `bound` is the bound of
    /// that parameter, and `broken` replaces `arg` to break it.
    fn site(&mut self, before: &str, arg: &str, after: &str, bound: &str, broken: &'static str) {
        let at = before.len()..before.len() + arg.len();
        self.sites.push((
            self.lines.len(),
            BoundSite {
                at,
                bound: bound.to_string(),
                broken,
            },
        ));
        self.push(format!("{before}{arg}{after}"));
    }
}

/// A declared interface, as `shapes` needs it.
struct Shape {
    name: String,
    /// Whether it takes a type parameter `T`.
    generic: bool,
    /// The interfaces it inherits, by place among the declared, and how each writes its argument.
    inherits: Vec<(usize, Inherited)>,
    requirements: Vec<Requirement>,
    /// The associated type it declares, if it does.
    assoc: Option<Assoc>,
}

/// Whether a requirement has a result, for the pick `pick` below 3: two in three do.
fn has_result(pick: usize) -> bool {
    pick != 0
}

/// Whether a draw below 2 comes up heads: the draw 0, which an input that ran out gives. The
/// first choice of a coin is what the program writes when the input is empty.
fn heads(draw: usize) -> bool {
    draw == 0
}

/// An associated type `A<n>` of an interface. A conformance chooses `plain` for it, or, when the
/// interface bounds it, the conforming type itself, which conforms to the interface.
struct Assoc {
    name: String,
    bounded: bool,
    /// The type a conformance chooses when the type is not bounded: `i64`, or the counted `string`.
    plain: &'static str,
}

impl Assoc {
    /// The associated type that `draw`, a pick below 18, gives interface `id`. The draw is in six
    /// parts of three: an associated type in the upper half, bounded by the interface itself in
    /// the last third, and chosen as `i64` rather than `string` in the first.
    fn drawn(id: usize, draw: usize) -> Option<Assoc> {
        let part = draw / 3;
        (part >= 3).then(|| Assoc {
            name: format!("A{id}"),
            bounded: part == 5,
            plain: if part == 3 { "i64" } else { "string" },
        })
    }

    /// The type chosen for it where `ty` conforms.
    fn chosen<'a>(&'a self, ty: &'a str) -> &'a str {
        if self.bounded { ty } else { self.plain }
    }

    /// The `type` line of a conformance of `ty`.
    fn choice(&self, ty: &str) -> String {
        format!("type {} = {}", self.name, self.chosen(ty))
    }

    /// A value of the chosen type, where `var` is a value of the type that conforms.
    fn value(&self, var: &str) -> String {
        match (self.bounded, self.plain) {
            (true, _) => var.to_string(),
            (false, "string") => "\"s\"".to_string(),
            (false, _) => "0".to_string(),
        }
    }
}

/// How the inheritance list of an interface writes the argument of an interface it inherits.
#[derive(Clone, Copy)]
enum Inherited {
    /// The inherited interface takes none: `I1`.
    Plain,
    /// The parameter of the inheriting interface: `I1<T>`.
    Own,
    /// A type that names no parameter: `I1<i64>`.
    Fixed,
}

/// An interface that a type conforms to, and the type that stands for its parameter `T` when it
/// takes one. A generic interface is conformed to with `i64`, and a class also with `string`.
#[derive(Clone, Copy, PartialEq)]
struct Conformed {
    interface: usize,
    arg: Option<&'static str>,
}

impl Conformed {
    /// The interface as a bound or a conformance writes it: `I1`, or `I1<i64>`.
    fn written(self, declared: &[Shape]) -> String {
        let name = &declared[self.interface].name;
        match self.arg {
            Some(arg) => format!("{name}<{arg}>"),
            None => name.clone(),
        }
    }
}

/// The result of a requirement that a call prints, and that each method gives its own value.
#[derive(Clone, Copy)]
enum Kind {
    Integer,
    Text,
}

/// The first value of a method with an `i64` result: the values are 10, 11 and so on.
const FIRST_VALUE: usize = 10;

/// The values of the methods that meet a requirement with an `i64` or a `string` result. Each
/// method of the program gets a value that no other method gets, so a call that reaches the
/// wrong method prints a different line.
#[derive(Default)]
struct Values {
    /// The number of each method with an `i64` result, by its type, its requirement and the
    /// argument of its interface.
    numbers: FxHashMap<(String, String, Option<&'static str>), usize>,
}

impl Values {
    /// What the method of `ty` for `requirement`, as the interface with `arg` for its parameter
    /// has it, returns and a call prints. A `string` names its type, requirement and argument,
    /// and holds no `@`. An `i64` is the next number of the table.
    fn value(
        &mut self,
        ty: &str,
        requirement: &str,
        arg: Option<&'static str>,
        kind: Kind,
    ) -> String {
        match kind {
            Kind::Text => match arg {
                Some(arg) => format!("{ty}.{requirement}.{arg}"),
                None => format!("{ty}.{requirement}"),
            },
            Kind::Integer => {
                let next = self.numbers.len();
                let key = (ty.to_string(), requirement.to_string(), arg);
                (FIRST_VALUE + *self.numbers.entry(key).or_insert(next)).to_string()
            }
        }
    }

    /// The line that the marked statement `mark` prints when it calls a method of `ty`.
    fn line(&mut self, ty: &str, mark: &Marked) -> String {
        let value = self.value(ty, &mark.requirement, mark.arg, mark.kind);
        format!("@d{} {value}", mark.n)
    }
}

/// A statement `print("@d<n> ...")` that prints the result of a call of a requirement, or the
/// `mut` parameter that the call wrote to, with the requirement (and the parameter) and the
/// argument that it calls through. The check of the output finds the line by its marker.
struct Marked {
    n: usize,
    requirement: String,
    arg: Option<&'static str>,
    kind: Kind,
}

/// A requirement `fn name(self, p: T, ...) -> R`. It may take `mut self`. A method of an enum
/// meets it with `mut self` or with plain `self`, and a method of a class with plain `self`. It
/// may take one more parameter `mut p: i64`: each method writes a value of its own to it, and each
/// call passes a place and prints it.
struct Requirement {
    name: String,
    mut_self: bool,
    params: Vec<Param>,
    ret: Option<RequirementType>,
}

/// A parameter of a requirement. A `mut` parameter is an `i64`, and its `ty.value` is a
/// placeholder: a call passes a place to it, so nothing reads that value.
struct Param {
    name: String,
    ty: RequirementType,
    mutable: bool,
}

/// A type that a requirement names, as written, and a value of it where `$` stands for a value of
/// the type that conforms and `@` for a value of the interface's parameter.
struct RequirementType {
    written: String,
    value: String,
}

impl RequirementType {
    /// The type as a conformance to the interface with `arg` for its parameter writes it.
    fn written(&self, arg: Option<&str>) -> String {
        if self.written == "T" {
            arg.expect("an interface that names `T` should take a parameter")
                .to_string()
        } else {
            self.written.clone()
        }
    }

    /// A value of the type for a conformance with `arg`, where `$` stands for `var`.
    fn value(&self, arg: Option<&str>, var: &str) -> String {
        let smallest = if arg == Some("string") { "\"s\"" } else { "0" };
        self.value.replace('$', var).replace('@', smallest)
    }
}

/// Every interface that a type conforms to when it conforms to `roots`: the roots and, after
/// each, those it inherits, each interface with its argument once.
fn conformed_closure(declared: &[Shape], roots: &[Conformed]) -> Vec<Conformed> {
    let mut stack: Vec<Conformed> = roots.iter().rev().copied().collect();
    let mut all: Vec<Conformed> = Vec::new();
    while let Some(c) = stack.pop() {
        if all.contains(&c) {
            continue;
        }
        for &(m, how) in declared[c.interface].inherits.iter().rev() {
            let arg = match how {
                Inherited::Plain => None,
                Inherited::Own => c.arg,
                Inherited::Fixed => Some("i64"),
            };
            stack.push(Conformed { interface: m, arg });
        }
        all.push(c);
    }
    all
}

/// Every requirement of the interfaces `entries`, each with the argument of its interface.
fn requirements_of<'a>(
    declared: &'a [Shape],
    entries: &[Conformed],
) -> Vec<(&'a Requirement, Option<&'static str>)> {
    (entries.iter())
        .flat_map(|c| {
            declared[c.interface]
                .requirements
                .iter()
                .map(|r| (r, c.arg))
        })
        .collect()
}

/// Whether `entries` hold one interface twice, with two arguments.
fn repeats(entries: &[Conformed]) -> bool {
    (entries.iter().enumerate())
        .any(|(i, c)| entries[..i].iter().any(|o| o.interface == c.interface))
}

impl Requirement {
    /// A method of `ty` that meets the requirement of the interface with `arg` for its parameter:
    /// `fn r(self, _p: T) -> R { value }`. A result `i64` or `string` has the value of `values`
    /// for the method. A `mut` parameter `p` is written first, with a value of its own:
    /// `fn r(self, mut p: i64) -> R { p = 10; value }`. With `by_mut`, the method takes `mut self`
    /// and writes it before that: `fn r(mut self) -> R { self = N.B(0); value }`. Only the enum
    /// `ty` has `by_mut`: it has the variant `B(i64)`, and the value that a call passes is `A`.
    fn method(
        &self,
        arg: Option<&'static str>,
        ty: &str,
        values: &mut Values,
        by_mut: bool,
    ) -> String {
        let mut method = format!("fn {}({}self", self.name, if by_mut { "mut " } else { "" });
        for param in &self.params {
            if param.mutable {
                write!(method, ", mut {}: i64", param.name)
            } else {
                write!(method, ", _{}: {}", param.name, param.ty.written(arg))
            }
            .expect("writing to a `String` should succeed");
        }
        method += ")";
        let write_back = self.mut_param().map(|param| {
            let number = values.value(ty, &self.written_key(param), arg, Kind::Integer);
            format!("{} = {number}", param.name)
        });
        let writes: Vec<String> = by_mut
            .then(|| format!("self = {ty}.B(0)"))
            .into_iter()
            .chain(write_back)
            .collect();
        let body = |value: String| {
            if writes.is_empty() {
                value
            } else {
                format!("{}; {value}", writes.join("; "))
            }
        };
        match (&self.ret, self.kind(arg)) {
            (Some(ret), Some(kind)) => {
                let value = values.value(ty, &self.name, arg, kind);
                let value = match kind {
                    Kind::Integer => value,
                    Kind::Text => format!("\"{value}\""),
                };
                write!(method, " -> {} {{ {} }}", ret.written(arg), body(value))
                    .expect("writing to a `String` should succeed");
            }
            (Some(ret), None) => {
                write!(
                    method,
                    " -> {} {{ {} }}",
                    ret.written(arg),
                    body(ret.value(arg, "self"))
                )
                .expect("writing to a `String` should succeed");
            }
            (None, _) => {
                let body = if writes.is_empty() {
                    String::new()
                } else {
                    format!(" {} ", writes.join("; "))
                };
                write!(method, " {{{body}}}").expect("writing to a `String` should succeed");
            }
        }
        method
    }

    /// The `mut` parameter, if the requirement has one.
    fn mut_param(&self) -> Option<&Param> {
        self.params.iter().find(|param| param.mutable)
    }

    /// The key of the number that a method writes to the `mut` parameter `param`: not that of the
    /// result, so each write-back has a number of its own.
    fn written_key(&self, param: &Param) -> String {
        format!("{}.{}", self.name, param.name)
    }

    /// The result that a call through the interface with `arg` prints, when it is an `i64` or a
    /// `string`.
    fn kind(&self, arg: Option<&str>) -> Option<Kind> {
        match self.ret.as_ref()?.written(arg).as_str() {
            "i64" => Some(Kind::Integer),
            "string" => Some(Kind::Text),
            _ => None,
        }
    }

    /// The call of the requirement on the value `var`, where `place` is the number `m` of the
    /// variable `m<m>` that the `mut` parameter takes.
    fn invocation(&self, var: &str, arg: Option<&str>, place: Option<usize>) -> String {
        let args: Vec<String> = (self.params.iter())
            .map(|param| match place {
                Some(m) if param.mutable => format!("mut m{m}"),
                _ => param.ty.value(arg, var),
            })
            .collect();
        format!("{var}.{}({})", self.name, args.join(", "))
    }

    /// The place for the `mut` parameter, if there is one: the number `m` of `m<m>`, which is
    /// `*next`, and the statement `let mut m<m> = 0`.
    fn place(&self, next: &mut usize) -> Option<(usize, String)> {
        self.mut_param().map(|_| {
            let m = take(next);
            (m, format!("let mut m{m} = 0"))
        })
    }

    /// The statement `print("@d<m> {m<m>}")` that prints the place of the `mut` parameter after a
    /// call, and the mark that it gives.
    fn written(&self, m: usize, arg: Option<&'static str>) -> (String, Marked) {
        let param = self
            .mut_param()
            .expect("a requirement with a place should have a `mut` parameter");
        let mark = Marked {
            n: m,
            requirement: self.written_key(param),
            arg,
            kind: Kind::Integer,
        };
        (format!("print(\"@d{m} {{m{m}}}\")"), mark)
    }

    /// The statements that call the requirement on the value `var`, and print an `i64` or a
    /// `string` result as `@d<n> {call}`; then, for a `mut` parameter, the one that prints its
    /// place as `@d<m> {m<m>}`. The statements come with their marks, in the order that they
    /// print. `n` is `*next`, and `m` is the next number after the one that the result takes,
    /// if any; the place `m<m>` is declared before the call.
    fn call(
        &self,
        var: &str,
        arg: Option<&'static str>,
        next: &mut usize,
    ) -> (Vec<String>, Vec<Marked>) {
        let printed = self.kind(arg).map(|kind| (take(next), kind));
        let place = self.place(next);
        let call = self.invocation(var, arg, place.as_ref().map(|&(m, _)| m));
        let (mut lines, mut marks) = (Vec::new(), Vec::new());
        lines.extend(place.as_ref().map(|(_, declaration)| declaration.clone()));
        match (&self.ret, printed) {
            (None, _) => lines.push(call),
            (Some(_), None) => lines.push(format!("let _ = {call}")),
            (Some(_), Some((n, kind))) => {
                lines.push(format!("print(\"@d{n} {{{call}}}\")"));
                marks.push(self.marked(n, arg, kind));
            }
        }
        if let Some((m, _)) = place {
            let (line, mark) = self.written(m, arg);
            lines.push(line);
            marks.push(mark);
        }
        (lines, marks)
    }

    fn marked(&self, n: usize, arg: Option<&'static str>, kind: Kind) -> Marked {
        Marked {
            n,
            requirement: self.name.clone(),
            arg,
            kind,
        }
    }

    /// A statement that calls the requirement on the value `var` of a type that conforms to its
    /// interface with other arguments too. Only the expected type of a result `T` picks the
    /// conformance, so the result is bound to a `let` of its type; a requirement with another
    /// result gives none.
    /// The result is printed as `call` prints it: the `let` is `d<n>`, and the `print` after it
    /// writes `@d<n> {d<n>}`. A `mut` parameter takes a place, and `call` shows the statements
    /// that declare and print it.
    fn picked_call(
        &self,
        var: &str,
        arg: Option<&'static str>,
        next: &mut usize,
    ) -> Option<(Vec<String>, Vec<Marked>)> {
        let ret = self.ret.as_ref().filter(|ty| ty.written == "T")?;
        let kind = self
            .kind(arg)
            .expect("a conformance that two arguments pick between should have `i64` or `string`");
        let n = take(next);
        let place = self.place(next);
        let call = self.invocation(var, arg, place.as_ref().map(|&(m, _)| m));
        let (mut lines, mut marks) = (Vec::new(), Vec::new());
        lines.extend(place.as_ref().map(|(_, declaration)| declaration.clone()));
        lines.push(format!("let d{n}: {} = {call}", ret.written(arg)));
        lines.push(format!("print(\"@d{n} {{d{n}}}\")"));
        marks.push(self.marked(n, arg, kind));
        if let Some((m, _)) = place {
            let (line, mark) = self.written(m, arg);
            lines.push(line);
            marks.push(mark);
        }
        Some((lines, marks))
    }
}

/// `*next`, and then the number after it.
fn take(next: &mut usize) -> usize {
    *next += 1;
    *next - 1
}

/// What a constant expression is known to be: an integer's or a `char`'s value, and a
/// `string`'s length.
#[derive(Clone, Copy)]
pub(crate) struct Folded {
    value: i128,
    size: u64,
}

/// The declarations of the forms of `gap_forms` that join `any` values and optionals of objects,
/// and that use `dbg` and `any` in a generic function. Their names start with `Gap` or `gap_`.
/// The text is fixed and makes no draw.
const ANY_GAP_ITEMS: &str = r"interface GapSeen { fn seen(self) -> i64 }
interface GapHeard { fn loud(self) -> i64 }
struct GapEye: GapSeen { v: i64; fn seen(self) -> i64 { self.v } }
struct GapLid: GapSeen { v: i64; fn seen(self) -> i64 { self.v + 1 } }
struct GapEar: GapHeard { fn loud(self) -> i64 { 2 } }
struct GapOwl: GapSeen { v: i64; fn seen(self) -> i64 { self.v } }
fn gap_id<T>(x: T) -> T { x }
enum GapLeaf<T> { Leaf(T) }
fn gap_shown<T: Display>(x: T) -> T {
    let _ = dbg(GapLeaf.Leaf(x))
    dbg(x)
}
fn gap_boxed<T: GapSeen>(x: T) -> any GapSeen { x }
fn gap_saw(x: any GapSeen) -> i64 { x.seen() }
struct GapFin: GapSeen { v: i64; fn seen(self) -> i64 { self.v + 2 } }
struct GapPushMut { n: i64; fn push(mut self, x: i64) { self.n += x } }
fn gap_pick<T>(a: T, _b: T) -> T { a }
fn gap_unseen<T: GapSeen>() -> T? { None }";

/// The declarations of the generic forms of `gap_forms`. Their names start with `Gap` or `gap_`.
/// The text is fixed and makes no draw. `gap_forms` writes the statements of `shapes` that use it.
const GENERIC_GAP_ITEMS: &str = r"interface GapSource { type Item; fn next(self) -> Item }
interface GapConvert<T> { fn convert(self) -> T }
interface GapHolds<Y> { type Item; fn gets(self) -> Item }
struct GapCount: GapSource { type Item = i64; n: i64; fn next(self) -> Item { self.n } }
struct GapTwice: GapConvert<i64> { k: i64; fn convert(self) -> i64 { self.k * 2 } }
struct GapPair: GapHolds<i64> { type Item = i64; k: i64; fn gets(self) -> Item { self.k } }
fn gap_chain<S: GapHolds<T.Item>, U: GapConvert<S.Item>, T: GapSource>(s: S, _t: T, u: U) -> [S.Item] { [s.gets(), u.convert()] }
struct GapKept { d: i64 }
struct GapLeft { d: i64 }
interface GapPick<T> { fn pick<U>(self, x: U) -> T }
struct GapPicker {}
extend GapPicker: GapPick<GapKept> { fn pick<U>(self, x: U) -> GapKept { GapKept(d: [x].len()) } }
extend GapPicker: GapPick<GapLeft> { fn pick<U>(self, x: U) -> GapLeft { GapLeft(d: [x].len() + 1) } }
extend GapPicker: GapConvert<GapKept> { fn convert(self) -> GapKept { GapKept(d: 3) } }
extend GapPicker: GapConvert<GapLeft> { fn convert(self) -> GapLeft { GapLeft(d: 4) } }
fn gap_take<T>(a: T, b: T) -> [T] { [a, b] }
fn gap_two<T: GapConvert<GapKept> & GapConvert<GapLeft>>(x: T) -> i64 {
    let k: GapKept = x.convert()
    let l: GapLeft = x.convert()
    k.d + l.d
}
struct GapCell<T> { value: T }
extend<T> GapCell<T>: GapConvert<T> { fn convert(self) -> T { self.value } }
extend<U> GapCell<U>: GapConvert<[U]> { fn convert(self) -> [U] { [self.value] } }
type GapLists<T> = [T]?
fn gap_lists(m: [i64]?) -> i64 {
    match m {
        GapLists.Some(xs) => xs.len()
        GapLists.None => 0
    }
}
interface GapStep { type Next: GapStep; type Item }
struct GapEnd: GapStep { type Next = GapEnd; type Item = i64 }
struct GapOn<T: GapStep>: GapStep { type Next = GapOn<T.Next>; type Item = i64 }
struct GapAt<T: GapStep> { v: T.Item }
interface GapSame { fn same(self, o: Self) -> bool }
interface GapLess: GapSame { fn less(self, o: Self) -> bool }
struct GapRack<T: GapLess>: GapLess { v: T; fn less(self, o: Self) -> bool { self.v.less(o.v) } }
extend<T: GapLess> GapRack<T>: GapSame { fn same(self, o: Self) -> bool { self.v.same(o.v) } }
struct GapNum: GapLess {
    n: i64
    fn same(self, o: GapNum) -> bool { self.n == o.n }
    fn less(self, o: GapNum) -> bool { self.n < o.n }
}
fn gap_same<T: GapSame>(a: T) -> bool { a.same(a) }
struct GapTwo<A, B> { _a: [A]; _b: B }
fn gap_result<E: Error>() -> Result<i64, E> { Ok(7) }
fn gap_empty<X>() -> GapTwo<X, bool> { GapTwo(_a: [], _b: true) }
fn gap_wait<T>(_c: GapTwo<T, bool>, _d: Result<T, string>) -> i64 { 1 }
fn gap_wide<T>(a: T, _b: T?) -> T { a }
interface GapShown { fn shown(self) -> i64 }
struct GapMade: GapShown { fn shown(self) -> i64 { 1 } }
struct GapBound<T: GapShown> { value: T }
type GapAlias<T> = GapBound<T>
interface GapOf<T> { fn of(self) -> T }
struct GapOne: GapOf<i64> { fn of(self) -> i64 { 1 } }
type GapAnyOf<T> = any GapOf<T>
interface GapNamed { type Named }
struct GapName: GapNamed {
    type Named = i64
}
type GapItem<S> = [S.Named]
fn gap_fnone<T>() -> T? { None }
fn gap_unit() {}
struct GapSw {
    fn nothing<T>(self) -> T? { None }
}
interface GapGetI { fn get(self, n: i64) -> i64 }
interface GapGetB { fn get(self, n: i64) -> bool }
struct GapGet {}
extend GapGet: GapGetI { fn get(self, n: i64) -> i64 { n } }
extend GapGet: GapGetB { fn get(self, n: i64) -> bool { n > 0 } }
fn gap_some<T>(x: T) -> T {
    if GapGet().get(1) { x } else { x }
}
interface GapPut<V> { fn put<U>(mut self, v: V, u: U) -> U }
struct GapSlot<T>: GapPut<T> {
    v: T
    fn put<U>(mut self, v: T, u: U) -> U {
        self.v = v
        u
    }
}
fn gap_bump<T: GapPut<i64>>(mut t: T) -> bool { t.put(5, true) }
struct GapBit: GapSource { type Item = bool; v: bool; fn next(self) -> bool { self.v } }
fn gap_put<S: GapSource>(_v: S.Item) -> S? { None }
struct GapBoxed: GapHolds<i64> { type Item = i64; k: i64; fn gets(self) -> Item { self.k } }
struct GapWrap: GapHolds<GapBoxed> { type Item = GapBoxed; b: GapBoxed; fn gets(self) -> Item { self.b } }
struct GapOut: GapConvert<GapBoxed> { k: i64; fn convert(self) -> GapBoxed { GapBoxed(k: self.k) } }
interface GapMembers {
    type C: GapConvert<Self.A.Item>
    type B: GapHolds<i64>
    type A: GapHolds<Self.B>
    fn get_a(self) -> Self.A.Item
    fn take(self, x: Self.A.Item) -> i64
    fn read_c(self, c: Self.C) -> i64
}
struct GapMembered: GapMembers {
    type C = GapOut
    type B = GapBoxed
    type A = GapWrap
    fn get_a(self) -> GapBoxed { GapBoxed(k: 12) }
    fn take(self, x: GapBoxed) -> i64 { GapWrap(b: x).gets().gets() }
    fn read_c(self, c: GapOut) -> i64 { c.convert().k }
}
fn gap_members<T: GapMembers>(o: T, c: T.C) -> i64 { o.take(o.get_a()) + o.read_c(c) }
interface GapParamBound<U: GapConvert<Self.A.Item>> {
    type B: GapHolds<i64>
    type A: GapHolds<Self.B>
    fn combine(self, u: U) -> Self.A.Item
    fn score(self, x: Self.A.Item) -> i64
}
struct GapScored: GapParamBound<GapOut> {
    type B = GapBoxed
    type A = GapWrap
    fn combine(self, u: GapOut) -> GapBoxed { u.convert() }
    fn score(self, x: GapBoxed) -> i64 { x.gets() }
}
fn gap_scored<U: GapConvert<P.A.Item>, P: GapParamBound<U>>(p: P, u: U) -> i64 { p.score(p.combine(u)) }
struct GapFnBox<T> {
    xs: [T]
    cb: (i64) -> i64
}
fn gap_fn_inc(x: i64) -> i64 { x + 1 }";

/// The declarations of the forms of `gap_forms` that reach lowering and the runtime. Their names
/// start with `Gap` or `gap_`. The text is fixed and makes no draw. `gap_forms` writes the
/// statements of `shapes` that use it.
const LOWERING_GAP_ITEMS: &str = r#"enum GapTerm {
    Num(i64)
    Neg(GapTerm)
}
fn gap_flip(e: GapTerm) -> GapTerm {
    match e {
        Neg(x) => GapTerm.Neg(gap_flip(x))
        other => other
    }
}
fn gap_depth(e: GapTerm) -> i64 {
    match e {
        Num(n) => n
        Neg(x) => 1 + gap_depth(x)
    }
}
enum GapLayered {
    End
    Next(GapLayered??)
}
struct GapHen {
    egg: GapEgg?
}
struct GapEgg {
    _hen: GapHen?
}
enum GapRun {
    Cell(string, GapRun?)
}
fn gap_cells(l: GapRun) -> i64 {
    match l {
        Cell(s, None) => s.len()
        Cell(_, Some(rest)) => 1 + gap_cells(rest)
    }
}
fn gap_sorted<T: Ord>(a: T, b: T, c: T) -> bool { a < b < c }
fn gap_tail(s: string, n: i64) -> string {
    if n == 0 { return s }
    gap_tail(s, n - 1)
}
struct GapMoveFile: NoCopy {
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
struct GapOwnShow: Display, Eq {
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
interface GapAcc {
    fn add(mut self, f: GapMoveFile, move s: string)
}
struct GapAccVal: GapAcc {
    buf: string
    fn add(mut self, f: GapMoveFile, move s: string) { self.buf += f.name + s }
}"#;

impl Gen<'_> {
    /// Writes the program, and returns its cost (decision 5), its known sites (decision 3) and the
    /// lines that the marked statements of `shapes` print (`Generated::expected`). With
    /// `main_args`, `main` takes `gap_args` and prints its length (`MAIN_ARGS_GATE`).
    #[expect(
        clippy::too_many_lines,
        reason = "orchestrates top-level program item generation in one sequence"
    )]
    pub(crate) fn program(&mut self, main_args: bool) -> (u64, Vec<Known>, Vec<String>) {
        // Half the fuel is `main`'s, which the items before it would otherwise often spend.
        let reserve = self.fuel / 2;
        self.fuel -= reserve;
        // The types come first, so the functions after them may use them; three quarters of
        // what is left are the functions', which the methods would otherwise often spend.
        let functions = self.fuel * 3 / 4;
        self.fuel -= functions;
        // A few structs come first, so a class or an enum may hold one. The rest come after, and
        // may hold a class or an enum.
        self.structs(true);
        for _ in 0..self.pick(MAX_TYPES + 1) {
            if self.pick(2) == 0 {
                self.class();
            } else {
                self.enumeration();
            }
        }
        self.structs(false);
        self.generics();
        self.aliases();
        self.fuel += functions;
        let mut items = 0;
        while items < MAX_ITEMS && self.pick(4) != 0 && self.spend(1) {
            if self.pick(2) == 0 {
                self.constant();
            } else {
                self.function(None, Takes::Nothing);
                self.w.line();
            }
            items += 1;
        }
        self.mut_functions();
        self.test_function();
        self.fuel += reserve;
        self.open_main(main_args);
        let sites: Vec<KnownSite> = (0..self.rewrite_pick(MAX_KNOWN + 1))
            .map(|n| self.known_site(n))
            .collect();
        let (values, panics): (Vec<KnownSite>, Vec<KnownSite>) =
            sites.into_iter().partition(|site| site.answer.is_ok());
        // Every value site comes first, so nothing panics before it.
        for site in &values {
            self.known_text(|g| {
                g.w.line();
                g.w.text(&format!("print(\"@{} {{{}}}\")", site.marker, site.call));
            });
        }
        self.print_gap_args(main_args);
        let keep_fallback = self.begin_keep_struct();
        self.read_struct_fields();
        self.main_stmts();
        self.mut_epilogue();
        let called = self.finish_keep_struct();
        self.scope.keep_seq = None;
        // One panic site at most, the last statement, which a `return` would skip; and seldom,
        // since a panic ends the run before `--rc-checks` looks for leaks.
        let panic = panics
            .into_iter()
            .next()
            .filter(|_| !self.ctx.returns && self.rewrite_pick(8) == 0);
        if let Some(site) = &panic {
            self.known_text(|g| {
                g.w.line();
                g.w.text(&format!("print(\"{}\")", super::panic_line(&site.marker)));
                g.w.line();
                g.w.text(&format!("print({})", site.call));
            });
        }
        if self.ctx.main_fail {
            self.w.line();
            self.w.text("if [1].len() == 0 { fail \"main failed\" }");
        }
        self.w.close();
        self.w.line();
        let sites: Vec<KnownSite> = values.into_iter().chain(panic).collect();
        for site in &sites {
            self.known_text(|g| {
                g.w.text(&site.function);
                g.w.line();
            });
        }
        self.optional_units();
        self.known_text(|g| {
            if keep_fallback {
                g.w.text("struct KeepBox: Display {\n    a: i64\n    b: string\n    xs: [i64]\n    fn bump(mut self) {\n        self.a += 1\n        self.xs.push(3)\n    }\n}\ninterface KeepSeen { fn keep_val(self) -> i64 }\nextend KeepBox: KeepSeen { fn keep_val(self) -> i64 { self.a } }\nfn keep_id<T>(x: T) -> T { x }\nfn keep_any(x: any KeepSeen) -> i64 { x.keep_val() }\nfn keep_bump(mut x: KeepBox) {\n    x.a += 1\n    x.xs.push(4)\n}");
            } else {
                g.w.text("fn keep_id<T>(x: T) -> T { x }");
            }
            g.w.line();
        });
        // After `main`, so that the interfaces move no choice of the items before them. They are
        // written only when `main` calls `shapes`, which uses each one.
        let expected = if called {
            let declared = self.interfaces();
            self.shapes(&declared)
        } else {
            Vec::new()
        };
        // The stdin comes last, so the first bytes choose the program's shape.
        for _ in 0..self.pick(MAX_LINES + 1) {
            let line = self.stdin_line();
            self.stdin += &line;
            self.stdin.push('\n');
        }
        let costs: Vec<[u64; DEPTHS]> = self.scope.funcs.iter().map(|f| f.cost).collect();
        let known = sites
            .into_iter()
            .map(|site| Known {
                marker: site.marker,
                answer: match site.answer {
                    Ok(value) => Answer::Value(value.to_string()),
                    Err(message) => Answer::Panic(message),
                },
            })
            .collect();
        (self.cost.of_main(&costs), known, expected)
    }

    /// `type Al<n> = T` or `type Al<n><T> = [T]`: another name for a type, or for a type over a
    /// parameter, that later types are now and then written as, and objects and variants built
    /// through.
    fn aliases(&mut self) {
        for id in 0..self.alias_pick(MAX_ALIASES + 1) {
            let name = format!("Al{id}");
            self.w.text(&format!("type {name}"));
            if heads(self.alias_pick(3)) {
                let wrap = [Wrap::Array, Wrap::Optional, Wrap::Nested][self.alias_pick(3)];
                self.w.text(&format!("<T> = {}", wrap.body()));
                self.scope.aliases.push(Alias {
                    name,
                    plain: None,
                    wrap: Some(wrap),
                });
            } else {
                let ty = self.alias_type();
                self.w.text(&format!(" = {ty}"));
                self.scope.aliases.push(Alias {
                    name,
                    plain: Some(ty),
                    wrap: None,
                });
            }
            self.w.line();
        }
    }

    /// The type of a plain alias: a value type, or a class or an enum declared so far, alone or
    /// in an array or an optional.
    fn alias_type(&mut self) -> Ty {
        let (types, generic) = (self.scope.types.len(), self.scope.generic_types.len());
        let pick = self.alias_pick(Ty::VALUES.len() + types + generic);
        let leaf = if pick < Ty::VALUES.len() {
            Ty::VALUES[pick].clone()
        } else if pick < Ty::VALUES.len() + types {
            self.scope.types[pick - Ty::VALUES.len()].clone()
        } else {
            self.scope.generic_types[pick - Ty::VALUES.len() - types].clone()
        };
        match self.alias_pick(4) {
            1 => Ty::Array(Box::new(leaf)),
            2 => Ty::Optional(Box::new(leaf)),
            3 => Ty::Array(Box::new(Ty::Array(Box::new(leaf)))),
            _ => leaf,
        }
    }

    /// Chooses a generated struct with fields and no `to_string` override, preferring one with an
    /// array or nested-struct field.
    fn pick_keep_struct(&self) -> Option<usize> {
        let eligible = || {
            self.scope
                .structs
                .iter()
                .enumerate()
                .filter(|(id, s)| s.applied.is_none() && !s.fields.is_empty() && id % 3 != 1)
        };
        eligible()
            .find(|(_, s)| {
                s.fields
                    .iter()
                    .any(|f| matches!(f.ty, Ty::Array(_) | Ty::Struct { .. }))
            })
            .or_else(|| eligible().next())
            .map(|(id, _)| id)
    }

    /// Binds `let keep` before `read_struct_fields()` and runs an initial bracketed pair so early
    /// returns still check immutability. Returns whether the `KeepBox` fallback was used.
    fn begin_keep_struct(&mut self) -> bool {
        let jumps = std::mem::take(&mut self.jumps);
        let leaves = std::mem::replace(&mut self.ctx.leaves, false);
        let fallback = if let Some(id) = self.pick_keep_struct() {
            let ty = self.scope.struct_ty(id);
            let fuel = std::mem::replace(&mut self.fuel, MUT_FUEL);
            self.swap_own_streams();
            self.known_text(|g| {
                g.w.line();
                g.statement(|g| {
                    g.w.text("let keep = ");
                    g.object(&ty);
                });
                g.w.line();
                g.w.text("let mut keep_copy = keep");
            });
            self.swap_own_streams();
            self.fuel = fuel;
            self.scope.keep_seq = Some(0);
            self.wrap_keep(|g| {
                g.known_text(|g| {
                    g.w.line();
                    g.w.text("keep_copy = keep_id(keep)");
                    g.w.line();
                    g.w.text("let _ = keep_copy");
                });
            });
            false
        } else {
            self.known_text(|g| {
                g.w.line();
                g.w.text("let keep = KeepBox(a: 7, b: \"ok\", xs: [1, 2])");
                g.w.line();
                g.w.text("let mut keep_copy = keep");
            });
            self.scope.keep_seq = Some(0);
            for call in [
                "let _ = keep_id(keep)",
                "let _ = keep_any(keep)",
                "keep_bump(mut keep_copy)",
                "keep_copy.bump()",
            ] {
                self.wrap_keep(|g| {
                    g.known_text(|g| {
                        g.w.line();
                        g.w.text(call);
                    });
                });
            }
            self.known_text(|g| {
                g.w.line();
                g.w.text("let _ = keep_copy");
            });
            true
        };
        self.ctx.leaves = leaves;
        self.jumps = jumps;
        fallback
    }

    /// Writes `print("@b<n> {keep}")`, runs `body`, and writes `print("@a<n> {keep}")` while
    /// `let keep` is active in `main`. Skips bracketing if `body` contains a `return` (such as
    /// `?? return` in a call argument), which could otherwise exit 0 between `@b` and `@a`.
    pub(crate) fn wrap_keep(&mut self, body: impl FnOnce(&mut Self)) {
        let Some(n) = self.scope.keep_seq else {
            body(self);
            return;
        };
        if !self.jumps.ret {
            self.scope.keep_seq = Some(n + 1);
            self.known_text(|g| {
                g.w.line();
                g.w.text(&format!("print(\"@b{n} {{keep}}\")"));
            });
            body(self);
            self.known_text(|g| {
                g.w.line();
                g.w.text(&format!("print(\"@a{n} {{keep}}\")"));
            });
            return;
        }
        let ret_before = std::mem::replace(&mut self.ctx.returns, false);
        let piece = self.w.swap(Piece::default());
        body(self);
        let body_returned = std::mem::replace(&mut self.ctx.returns, ret_before);
        self.ctx.returns |= body_returned;
        let inner = self.w.swap(piece);
        if body_returned {
            self.w.paste(&inner);
            return;
        }
        self.scope.keep_seq = Some(n + 1);
        self.known_text(|g| {
            g.w.line();
            g.w.text(&format!("print(\"@b{n} {{keep}}\")"));
        });
        self.w.paste(&inner);
        self.known_text(|g| {
            g.w.line();
            g.w.text(&format!("print(\"@a{n} {{keep}}\")"));
        });
    }

    /// Optionally calls `shapes()` wrapped in a `let` struct check. Returns whether `main` calls
    /// `shapes()`.
    fn finish_keep_struct(&mut self) -> bool {
        // Whether `main` calls the function of the conformances that follows it. The choice is
        // made after the statements, so it moves none of theirs.
        let called = heads(self.pick(2));
        if called {
            self.wrap_keep(|g| {
                g.w.line();
                g.cost.statement();
                g.w.text("shapes()");
            });
        }
        called
    }

    /// Writes the text of a known site or of the forms of `gap_forms` by `write`, which the
    /// coverage test leaves out.
    fn known_text(&mut self, write: impl FnOnce(&mut Self)) {
        #[cfg(test)]
        let start = self.w.out.program.len();
        write(self);
        #[cfg(test)]
        self.known_text.push(start..self.w.out.program.len());
    }

    /// The known site `k<n>`: its function, of `let`s each an operator over two of the
    /// parameters and the `let`s before, a call of it, and its result.
    fn known_site(&mut self, n: usize) -> KnownSite {
        let ints: Vec<IntType> = NumberType::ACTIVE
            .iter()
            .filter_map(|num| match num {
                NumberType::Int(int) => Some(*int),
                NumberType::Float(_) => None,
            })
            .collect();
        let int = ints[self.rewrite_pick(ints.len())];
        let ty = Ty::Int(int);
        let (first, second) = (self.known_arg(int), self.known_arg(int));
        let marker = format!("k{n}");
        let mut function = format!("fn {marker}(a: {ty}, b: {ty}) -> {ty} {{");
        let mut names = vec!["a".to_string(), "b".to_string()];
        let mut values = vec![Ok(first.1), Ok(second.1)];
        for _ in 0..=self.rewrite_pick(MAX_STEPS) {
            let (left, right) = (
                self.rewrite_pick(names.len()),
                self.rewrite_pick(names.len()),
            );
            let op = self.rewrite_pick(OPS.len());
            let name = format!("t{}", names.len() - 1);
            let (l, r) = (&names[left], &names[right]);
            write!(function, "\n    let {name} = ({l}{}{r})", OPS[op])
                .expect("writing to a `String` should succeed");
            // A step after one that panicked never runs.
            let value = values[left]
                .and_then(|l| values[right].and_then(|r| arithmetic_value(&ty, op, l, r)));
            names.push(name);
            values.push(value);
        }
        let last = names.last().expect("a known function should have a `let`");
        write!(function, "\n    {last}\n}}").expect("writing to a `String` should succeed");
        let answer = values[2..]
            .iter()
            .find(|value| value.is_err())
            .unwrap_or(&values[values.len() - 1]);
        KnownSite {
            call: format!("{marker}({}, {})", first.0, second.0),
            marker,
            function,
            answer: *answer,
        }
    }

    /// An argument of a known site: a literal of `int`, often at an end of its range, and its
    /// value.
    fn known_arg(&mut self, int: IntType) -> (String, i128) {
        let n = if int.is_signed() {
            let any = self
                .ru
                .int_in_range(int.min().max(-1_000)..=int.max().min(1_000))
                .unwrap_or(0);
            [0, 1, -1, 7, int.max(), int.min(), any][self.rewrite_pick(7)]
        } else {
            let any = self.ru.int_in_range(0..=int.max()).unwrap_or(0);
            [0, 1, 2, int.max(), any][self.rewrite_pick(5)]
        };
        let text = if n < 0 {
            format!("(-{})", n.unsigned_abs())
        } else {
            n.to_string()
        };
        (text, n)
    }

    /// Writes the head of `main` and opens its body. With `main_args`, `main` takes `gap_args`.
    /// That text is known text, so `plain` holds `fn main() `. With `main_fail`, `main` returns
    /// `unit | string`, kept in `plain` so coverage checks see `$entry` and `MainFailed`.
    fn open_main(&mut self, main_args: bool) {
        self.w.text("fn main(");
        if main_args {
            self.known_text(|g| g.w.text("gap_args: [string]"));
        }
        self.w.text(") ");
        if self.ctx.main_fail {
            self.w.text("-> unit | string ");
        }
        self.open_body();
    }

    /// With `main_args`, writes the first statement of `main` after the known sites: it prints the
    /// length of `gap_args`. The answer check needs the known sites to print the first lines. The
    /// text is known text, so `plain` holds no print.
    fn print_gap_args(&mut self, main_args: bool) {
        if main_args {
            self.known_text(|g| {
                g.w.line();
                g.w.text("print(gap_args.len())");
            });
        }
    }

    /// Opens the body of a function or `main`, which counts its own cost.
    fn open_body(&mut self) {
        self.cost = Cost::default();
        self.jumps = Jumps::default();
        self.jumps.ret = true;
        self.w.open();
    }

    /// Occasionally emits a `@test` function with no parameters and a `unit` body.
    fn test_function(&mut self) {
        let kind = self.unit_pick(5);
        if kind == 0 {
            return;
        }
        let name = self.scope.fresh("test");
        let attr = match kind {
            1 => "@test".to_string(),
            2 => format!("@test(timeout: {})", self.unit_pick(60) + 1),
            3 => "@test(panic: \"boom\")".to_string(),
            _ => "@test(skip: \"generated\")".to_string(),
        };
        let body = if kind == 3 {
            "panic(\"boom\")"
        } else {
            "assert(true)"
        };
        self.w.text(&attr);
        self.w.line();
        self.w.text(&format!("fn {name}() {{ {body} }}"));
        self.w.line();
    }

    /// `fn f(depth: i64, params) -> R { if depth <= 0 { return default } ... value }`, or a
    /// method `fn m(self, depth: i64, ...)` of the class, struct or enum `owner`. `takes` says
    /// what is `mut`: the parameters, or `self` of a struct or an enum. A method with `mut self`
    /// writes it last, before its result, as W0002 asks.
    #[expect(
        clippy::too_many_lines,
        reason = "one function writes the signature, the scope and the body of each function"
    )]
    fn function(&mut self, owner: Option<&Ty>, takes: Takes) {
        let name = self.scope.fresh(if owner.is_some() { "m" } else { "f" });
        let params = self.draw_params(takes.most_params());
        let ret = if self.pick(Ty::VALUES.len() + 1) == 0 {
            Ty::Unit
        } else {
            self.any_type()
        };
        let ret_size = self.size_for(&ret, &SIZES);
        // A `mut self` takes the largest place that a local of a mutable value may hold, as a
        // `mut` parameter does.
        let receiver_size = owner
            .filter(|_| takes.receiver())
            .map(|own| self.size_for(own, &[SIZES[2]]));
        let receiver = match (owner, takes.receiver()) {
            (None, _) => "",
            (Some(_), false) => "self, ",
            (Some(_), true) => "mut self, ",
        };
        let inlining = self.unit_pick(3);
        let (inline, noinline, deprecated) = (inlining == 1, inlining == 2, self.unit_pick(4) == 1);
        if deprecated {
            self.w.text("@deprecated(reason: \"use another\")");
            self.w.line();
        }
        if inline {
            self.w.text("@inline");
            self.w.line();
        } else if noinline {
            self.w.text("@noinline");
            self.w.line();
        }
        self.w.text(&format!("fn {name}({receiver}depth: i64"));
        for (param, ty, _, adds) in &params {
            let written = self.spelled_in(ty, owner);
            let keyword = if adds.is_some() { "mut " } else { "" };
            self.w.text(&format!(", {keyword}{param}: {written}"));
        }
        self.w.text(")");
        if ret != Ty::Unit {
            let written = self.spelled_in(&ret, owner);
            self.w.text(&format!(" -> {written}"));
        }
        self.w.text(" ");
        #[cfg(test)]
        self.mut_lens.extend(
            (params.iter())
                .filter_map(|(name, _, _, adds)| Some((name.clone(), adds.as_ref()?.len))),
        );
        self.scope.funcs.push(Func {
            name,
            owner: owner.cloned(),
            mut_self: receiver_size,
            params: params
                .iter()
                .map(|(_, ty, size, _)| (ty.clone(), *size))
                .collect(),
            muts: params.iter().map(|&(.., adds)| adds).collect(),
            ret: ret.clone(),
            ret_size,
            cost: [1; DEPTHS],
            inline,
            inline_calls: 0,
        });
        self.scope.func = Some(self.scope.funcs.len() - 1);
        self.scope.open();
        let plain = self.plain_owner(owner);
        if let Some(class) = owner {
            let name = "self".to_string();
            self.scope.vars.push(match receiver_size {
                Some(size) => mut_param(name, class.clone(), size, Adds::default()),
                None => param(name, class.clone(), class.floor()),
            });
        }
        self.scope
            .vars
            .push(param("depth".to_string(), Ty::Int(IntType::I64), 0));
        for (name, ty, size, adds) in params {
            let var = match adds {
                Some(adds) => mut_param(name, ty, size, adds),
                None => param(name, ty, size),
            };
            self.scope.vars.push(var);
        }
        self.open_body();
        self.w.line();
        self.w.text("if depth <= 0 ");
        self.w.open();
        self.w.line();
        self.w.text("return");
        if ret != Ty::Unit {
            let value = self.default(&ret);
            self.w.text(&format!(" {value}"));
        }
        self.w.close();
        // The call comes first, so that it sees the `self` that the caller gave.
        if takes.receiver() {
            let itself = self.scope.funcs.len() - 1;
            self.mut_self_recursion(itself);
        }
        self.mut_uses_first();
        self.stmts(false);
        if let (true, Some(own)) = (takes.receiver(), owner) {
            self.write_self(own);
        }
        if ret != Ty::Unit {
            self.w.line();
            if plain {
                self.declared(&ret, ret_size);
            } else {
                self.expr(&ret, ret_size);
            }
        }
        self.w.close();
        self.scope.close();
        let own = self
            .scope
            .func
            .take()
            .expect("a function's body should be open");
        let costs: Vec<[u64; DEPTHS]> = self.scope.funcs.iter().map(|f| f.cost).collect();
        let cost = self.cost.of_function(&costs, own);
        self.scope
            .funcs
            .last_mut()
            .expect("the function should have been pushed")
            .cost = cost;
    }

    /// The parameters of a function after `depth`: each name, type, the most size an argument
    /// may take, and what a `mut` parameter adds. Up to `most` are `mut`, the first for sure.
    fn draw_params(&mut self, most: usize) -> Vec<(String, Ty, u64, Option<Adds>)> {
        let mut params = Vec::new();
        let mut muts = 0;
        let count = if most > 0 {
            1 + self.pick(MAX_PARAMS)
        } else {
            self.pick(MAX_PARAMS + 1)
        };
        for _ in 0..count {
            let ty = self.any_type();
            // The first is, so that the function has one.
            let mutable = most > 0 && (params.is_empty() || muts < most && self.pick(2) == 0);
            muts += usize::from(mutable);
            // A `mut` parameter takes the largest place that a local of a mutable value may hold.
            let size = self.size_for(&ty, if mutable { &[SIZES[2]] } else { &SIZES });
            let adds = mutable.then(|| self.mut_adds(&ty));
            params.push((self.scope.fresh("v"), ty, size, adds));
        }
        params
    }

    /// The last statement of a method that takes `mut self`, before its result: `self = e`, so
    /// that its `mut` changes something (W0002), and the statements before it read the `self`
    /// that the caller gave.
    fn write_self(&mut self, own: &Ty) {
        self.w.line();
        self.cost.statement();
        self.statement(|g| {
            g.w.text("self = ");
            g.expr(own, own.floor());
        });
    }

    /// A method of the struct or enum `owner` that takes `mut self`. It is written from streams
    /// and with fuel of its own, so no choice of the type that holds it moves. Its body may hold
    /// a `mut` call, as the body of a `mut` function does: a call may name `self`.
    fn mut_self_method(&mut self, owner: &Ty) {
        let fuel = std::mem::replace(&mut self.fuel, MUT_FUEL);
        self.swap_own_streams();
        self.ctx.mut_fn = true;
        let takes = [Takes::SelfAlone, Takes::SelfAndParam][self.pick(2)];
        self.function(Some(owner), takes);
        self.ctx.mut_fn = false;
        self.swap_own_streams();
        self.fuel = fuel;
    }

    /// Now and then, up to two functions with `mut` parameters, after the others. Each is a
    /// function, or, as often, a method in an `extend K<n>` or `extend S<n>` block. The block is
    /// of a class or a struct that is no instance of a generic one. They are written from the
    /// spare streams with fuel of their own, so no other function or item moves for them. No
    /// ordinary call names them (`callees`): only a `mut` call does.
    fn mut_functions(&mut self) {
        for _ in 0..self.mut_pick(MAX_MUT_FUNCTIONS + 1) {
            let fuel = std::mem::replace(&mut self.fuel, MUT_FUEL);
            self.swap_streams();
            self.ctx.mut_fn = true;
            let plain: Vec<Ty> = (0..self.scope.structs.len())
                .filter(|&id| self.scope.structs[id].applied.is_none())
                .map(|id| self.scope.struct_ty(id))
                .collect();
            if self.pick(2) == 1 && !plain.is_empty() {
                let ty = plain[self.pick(plain.len())].clone();
                self.w.text(&format!("extend {ty} "));
                self.w.open();
                self.w.line();
                self.function(Some(&ty), Takes::Params);
                self.w.close();
            } else {
                self.function(None, Takes::Params);
            }
            self.ctx.mut_fn = false;
            self.w.line();
            self.swap_streams();
            self.fuel = fuel;
        }
    }

    /// A read of each field of each struct, first in `main`, so no field stays unread (W0013). A
    /// generic struct is read through its first instance. It is written from the spare streams
    /// with fuel of its own, so no other statement moves for it.
    fn read_struct_fields(&mut self) {
        let mut generics = Vec::new();
        let fuel = std::mem::replace(&mut self.fuel, MUT_FUEL);
        self.swap_streams();
        for id in 0..self.scope.structs.len() {
            let generic = self.scope.structs[id].applied.as_ref().map(|a| a.generic);
            if generic.is_some() {
                if generics.contains(&generic) {
                    continue;
                }
                generics.push(generic);
            }
            let ty = self.scope.struct_ty(id);
            for field in 0..self.scope.structs[id].fields.len() {
                let name = self.scope.structs[id].fields[field].name.clone();
                self.w.line();
                self.cost.statement();
                self.statement(|g| {
                    g.w.text("let _ = ((");
                    g.expr(&ty, ty.floor());
                    g.w.text(&format!(")).{name}"));
                });
            }
        }
        self.swap_streams();
        self.fuel = fuel;
    }

    /// A `mut` function changes what it gets: each parameter that adds something has a statement
    /// for each thing it may do, before the others.
    fn mut_uses_first(&mut self) {
        for v in 0..self.scope.vars.len() {
            let uses = if self.scope.vars[v].assignable {
                self.mut_uses(v)
            } else {
                Vec::new()
            };
            for usage in uses {
                // A statement before this one may have taken what it needs.
                if !self.mut_uses(v).contains(&usage) {
                    continue;
                }
                self.w.line();
                self.cost.statement();
                self.statement(|g| g.mut_use(v, usage));
            }
        }
    }

    /// What a `mut` parameter of `ty` may add to its place: a `string` takes room for `+=`, and
    /// an array a length from which an element may be written, growth for `push`, and, when its
    /// elements are strings, room. A type that holds a class object adds nothing (decision 4).
    fn mut_adds(&mut self, ty: &Ty) -> Adds {
        match ty {
            Ty::String => Adds {
                room: [0, 16][self.pick(2)],
                ..Adds::default()
            },
            Ty::Array(element) => Adds {
                room: if **element == Ty::String {
                    [0, 16][self.pick(2)]
                } else {
                    0
                },
                grow: [0, GROW][self.pick(2)],
                len: self.upto(MAX_MUT_LEN),
            },
            _ => Adds::default(),
        }
    }

    /// `spell`, except that the class `owner` of the method being written is now and then
    /// `Self`.
    fn spelled_in(&mut self, ty: &Ty, owner: Option<&Ty>) -> String {
        if owner == Some(ty) && heads(self.pick(2)) {
            return "Self".to_string();
        }
        self.spell(ty)
    }

    /// `interface I<n>[<T>][: I<m>[<A>], ...] { fn r(self, ...) ... }`: requirements over `Self`,
    /// `i64`, `string`, a declared type and the interface's parameter, and some earlier interfaces
    /// inherited, each with an argument that is the parameter alone or names none. Gives what
    /// `shapes` needs of each.
    fn interfaces(&mut self) -> Vec<Shape> {
        let mut shapes: Vec<Shape> = Vec::new();
        for id in 0..self.pick(MAX_INTERFACES + 1) {
            // One byte decides whether it takes a parameter, as before, and which associated type
            // it declares, so that the choices after it stay where they were: 18 is a multiple of
            // 3.
            let draw = self.pick(18);
            let takes = draw.is_multiple_of(3);
            let mut inherits: Vec<(usize, Inherited)> = Vec::new();
            if id > 0 {
                for _ in 0..self.pick(3) {
                    let earlier = self.pick(id);
                    if inherits.iter().all(|&(m, _)| m != earlier) {
                        let how = match (shapes[earlier].generic, takes) {
                            (false, _) => Inherited::Plain,
                            (true, true) => Inherited::Own,
                            (true, false) => Inherited::Fixed,
                        };
                        inherits.push((earlier, how));
                    }
                }
            }
            let param = if takes { "<T>" } else { "" };
            let assoc = Assoc::drawn(id, draw);
            self.w.text(&format!("interface I{id}{param}"));
            if !inherits.is_empty() {
                let list: Vec<String> = inherits
                    .iter()
                    .map(|&(m, how)| match how {
                        Inherited::Plain => format!("I{m}"),
                        Inherited::Own => format!("I{m}<T>"),
                        Inherited::Fixed => format!("I{m}<i64>"),
                    })
                    .collect();
                self.w.text(&format!(": {}", list.join(", ")));
            }
            self.w.text(" ");
            self.w.open();
            if let Some(assoc) = &assoc {
                self.w.line();
                let bound = if assoc.bounded {
                    format!(": I{id}{}", if takes { "<T>" } else { "" })
                } else {
                    String::new()
                };
                self.w.text(&format!("type {}{bound}", assoc.name));
            }
            let mut requirements = Vec::new();
            for _ in 0..self.pick(MAX_REQUIREMENTS + 1) {
                requirements.push(self.requirement(takes, assoc.as_ref()));
            }
            self.w.close();
            self.w.line();
            shapes.push(Shape {
                name: format!("I{id}"),
                generic: takes,
                inherits,
                requirements,
                assoc,
            });
        }
        shapes
    }

    /// A requirement of an interface, written to its body. `takes` says whether the interface
    /// takes a parameter, and `assoc` is its associated type. The spare stream draws the `mut`
    /// parameter and `mut self`, so no other choice moves.
    fn requirement(&mut self, takes: bool, assoc: Option<&Assoc>) -> Requirement {
        let name = self.scope.fresh("r");
        let mut params = Vec::new();
        for _ in 0..self.pick(3) {
            let name = self.scope.fresh("p");
            let ty = self.requirement_type(takes, None);
            params.push(Param {
                name,
                ty,
                mutable: false,
            });
        }
        // The spare stream draws the `mut` parameter, so no other choice moves.
        if self.mut_pick(2) == 1 {
            let at = self.mut_pick(params.len() + 1);
            params.insert(
                at,
                Param {
                    name: self.scope.fresh("p"),
                    ty: RequirementType {
                        written: "i64".to_string(),
                        value: "0".to_string(),
                    },
                    mutable: true,
                },
            );
        }
        // The spare stream draws `mut self` too, after the `mut` parameter.
        let mut_self = self.mut_pick(2) == 1;
        let mut signature = format!("fn {name}({}self", if mut_self { "mut " } else { "" });
        for param in &params {
            let mutable = if param.mutable { "mut " } else { "" };
            write!(signature, ", {mutable}{}: {}", param.name, param.ty.written)
                .expect("writing to a `String` should succeed");
        }
        signature += ")";
        let ret = has_result(self.pick(3)).then(|| self.requirement_type(takes, assoc));
        if let Some(ty) = &ret {
            write!(signature, " -> {}", ty.written).expect("writing to a `String` should succeed");
        }
        self.w.line();
        self.w.text(&signature);
        Requirement {
            name,
            mut_self,
            params,
            ret,
        }
    }

    /// A type a requirement of an interface may name: `Self`, `T` when it has a parameter, its
    /// associated type `assoc` (as a result only: a caller has no value of it), or one that names
    /// none.
    fn requirement_type(&mut self, takes: bool, assoc: Option<&Assoc>) -> RequirementType {
        #[cfg(test)]
        let defaults_before = {
            REQUIREMENT_TYPES.with(|c| c.set([c.get()[0] + 1, c.get()[1], c.get()[2], c.get()[3]]));
            DEFAULT_CALLS.get()
        };
        let plain = |written: &str, value: &str| {
            #[cfg(test)]
            REQUIREMENT_TYPES.with(|c| c.set([c.get()[0], c.get()[1] + 1, c.get()[2], c.get()[3]]));
            RequirementType {
                written: written.to_string(),
                value: value.to_string(),
            }
        };
        // The choices, in order: the fixed ones, `T` when the interface has a parameter, and a
        // declared type when there is one. Only the pick is built. The fifth is the associated
        // type, when there is one, in place of `Self?`, so that the picks of an interface without
        // one stay as they were.
        let fixed = [
            ("i64", "0"),
            ("string", "\"s\""),
            ("Self", "$"),
            ("[Self]", "[$]"),
        ];
        let declared = (!self.scope.types.is_empty()).then(|| self.pick(self.scope.types.len()));
        let choice = self.pick(5 + usize::from(takes) + usize::from(declared.is_some()));
        let ty = match (choice, assoc, declared) {
            (0..=3, ..) => plain(fixed[choice].0, fixed[choice].1),
            (4, Some(assoc), _) => plain(&assoc.name, &assoc.value("$")),
            (4, None, _) => plain("Self?", "None"),
            (5, ..) if takes => plain("T", "@"),
            (_, _, Some(at)) => {
                #[cfg(test)]
                REQUIREMENT_TYPES
                    .with(|c| c.set([c.get()[0], c.get()[1], c.get()[2] + 1, c.get()[3]]));
                let declared = self.scope.types[at].clone();
                plain(&declared.to_string(), &self.default(&declared))
            }
            _ => unreachable!("a pick should be one of the choices"),
        };
        #[cfg(test)]
        if DEFAULT_CALLS.get() > defaults_before {
            REQUIREMENT_TYPES.with(|c| c.set([c.get()[0], c.get()[1], c.get()[2], c.get()[3] + 1]));
        }
        ty
    }

    /// For each interface, a class and an enum that conform to it, each in its declaration list or
    /// in an `extend` block (a block for every interface it holds, when the class conforms to a
    /// generic interface twice), with a plain `extend` block; a generic function `via<n>` whose
    /// bound is the interface and that calls every requirement through it, including those of the
    /// interfaces it inherits; a generic class `H<n>` with the interface as the bound of its
    /// parameter; a generic function `later<n>`, with the interface as its bound, which takes `T`
    /// bare and inside other types (`Gen::later`), and the helpers `same`, `none_of`, `pair` and
    /// the class `Two`, which its call uses; and, when two interfaces are declared, a class that
    /// conforms to both and a function with both as bounds. A generic interface is conformed to
    /// with `i64`, and the class with `string` as well. And `fn shapes()`, which calls each method
    /// on a value of each type and the generic functions with both types, and builds the class. A
    /// call on a type with two conformances to one interface is picked by the type of its result.
    /// A method with an `i64` or `string` result holds a value of its own (`Values`). Each call
    /// that prints a result writes `@d<n> <value>`: the calls in `shapes`, and in the generic
    /// functions it calls. A requirement with a `mut` parameter writes a value of its own to it.
    /// Each call of it passes a place and prints the place after the call as `@d<n> <value>`
    /// as well. Gives the lines that `shapes` prints (the answer check). The other methods
    /// hold the smallest value of their result. Each interface is used, so none is reported.
    /// Records the bound sites of its calls (the bound check).
    fn shapes(&mut self, declared: &[Shape]) -> Vec<String> {
        let mut calls = Calls::default();
        let once = |k: usize| Conformed {
            interface: k,
            arg: declared[k].generic.then_some("i64"),
        };
        if !declared.is_empty() {
            // The helpers whose calls `later` uses in its arguments.
            for item in [
                "fn same<X>(x: X) -> X { x }",
                "fn none_of<X>() -> X? { None }",
                "struct Two<A, B> {\n    _a: A?\n    _b: B?\n}",
                "fn pair<X>() -> Two<X, X> { Two(_a: None, _b: None) }",
            ] {
                self.w.text(item);
                self.w.line();
            }
        }
        for (k, shape) in declared.iter().enumerate() {
            let single = [once(k)];
            let mut values = Vec::new();
            let mut types = Vec::new();
            // A class and an enum.
            for class in [true, false] {
                let (ty, value, var) = if class {
                    (format!("Q{k}"), format!("Q{k}(v: 1)"), format!("q{k}"))
                } else {
                    (format!("N{k}"), format!("N{k}.A"), format!("n{k}"))
                };
                // The class also conforms to a generic interface with `string`.
                let roots: Vec<Conformed> = if class && shape.generic {
                    let string = Conformed {
                        interface: k,
                        arg: Some("string"),
                    };
                    vec![single[0], string]
                } else {
                    single.to_vec()
                };
                let listed = heads(self.pick(2));
                let (entries, mutated) =
                    self.conforming_type(class, &ty, &roots, declared, listed, &mut calls);
                // A method that takes `mut self` changes `var`.
                let keyword = if mutated { "let mut" } else { "let" };
                calls.push(format!("{keyword} {var} = {value}"));
                // The requirements of the interface, and of those it inherits.
                Self::direct_calls(declared, &entries, &var, &ty, &mut calls);
                calls.push(format!("print({var}.plain())"));
                values.push(var);
                types.push(ty);
            }
            let bound = once(k).written(declared);
            let (marks, via_gives) =
                self.calls_through_bounds(k, declared, (&values, &types), &mut calls);
            self.w.text(&format!("struct H{k}<T: {bound}> "));
            self.w.open();
            self.w.line();
            self.w.text("v: T");
            self.w.close();
            self.w.line();
            calls.site(
                &format!("let h{k} = H{k}(v: "),
                &values[0],
                ")",
                &bound,
                NO_BOUND,
            );
            calls.push(format!("print(h{k}.v.plain())"));
            self.generic_extension(k, declared, (&values[0], &marks), via_gives, &mut calls);
            self.later(k, &bound, &values, &mut calls);
        }
        // Two interfaces in one bound: a class that conforms to both.
        if declared.len() >= 2 {
            let roots = [once(0), once(1)];
            let (a, b) = (roots[0].written(declared), roots[1].written(declared));
            let all = requirements_of(declared, &conformed_closure(declared, &roots));
            self.conforming_type(true, "QBoth", &roots, declared, true, &mut calls);
            let marks = self.via("both", &format!("{a} & {b}"), &all, &mut calls);
            calls.push("let qboth = QBoth(v: 1)");
            let gives = all.iter().any(|(r, _)| r.mut_self);
            let (before, after, _) = calls.around(("both(", ")"), gives, "QBoth");
            calls.site(&before, "qboth", &after, &format!("{a} & {b}"), NO_BOUND);
            calls.runs(&marks, "QBoth");
        }
        self.language_bounds(!declared.is_empty(), &mut calls);
        self.any_mut_self(&mut calls);
        self.safe_chain_values(&mut calls);
        self.move_only_values(&mut calls);
        self.function_values(&mut calls);
        self.closures(&mut calls);
        self.iterators_and_extensions(&mut calls);
        self.any_values(&mut calls);
        self.fail_values(&mut calls);
        self.gap_forms(&mut calls);
        calls.extend(self.associated_cycle());
        let expected = std::mem::take(&mut calls.expected);
        self.write_shapes(calls);
        expected
    }

    /// The calls of the generic functions `via<k>` and `pick<k>` on the value of each of `types`,
    /// the values `values`, which the bound sites mark. Gives the marked statements of `via<k>`,
    /// and whether it gives its argument back, as it does when a requirement takes `mut self`.
    fn calls_through_bounds(
        &mut self,
        k: usize,
        declared: &[Shape],
        (values, types): (&[String], &[String]),
        calls: &mut Calls,
    ) -> (Vec<Marked>, bool) {
        let single = [Conformed {
            interface: k,
            arg: declared[k].generic.then_some("i64"),
        }];
        let all = requirements_of(declared, &conformed_closure(declared, &single));
        let bound = single[0].written(declared);
        let marks = self.via(&format!("via{k}"), &bound, &all, calls);
        let via_gives = all.iter().any(|(r, _)| r.mut_self);
        for (var, ty) in values.iter().zip(types) {
            let (before, after, n) = calls.around((&format!("via{k}("), ")"), via_gives, ty);
            calls.site(&before, var, &after, &bound, NO_BOUND);
            calls.runs(&marks, ty);
            if let Some(n) = n {
                let changed = calls.changes(ty, all.iter().map(|&(r, _)| r));
                calls.expect_kept(n, changed);
            }
        }
        if let Some(assoc) = &declared[k].assoc {
            let marks = self.via_assoc(k, declared, calls);
            // The function gives `y` back when it calls a requirement, which `bounded` says.
            let gives = assoc.bounded && declared[k].requirements.iter().any(|r| r.mut_self);
            for (var, ty) in values.iter().zip(types) {
                let tail = format!(", {})", assoc.value(var));
                let (before, after, n) = calls.around((&format!("pick{k}("), &tail), gives, ty);
                // `pick` drops its result unless `around` reads it.
                let (before, after) = if gives {
                    (before, after)
                } else {
                    (format!("let _ = {before}"), after)
                };
                calls.site(&before, var, &after, &bound, NO_BOUND);
                calls.runs(&marks, ty);
                if let Some(n) = n {
                    let changed = calls.changes(ty, &declared[k].requirements);
                    calls.expect_kept(n, changed);
                }
            }
        }
        (marks, via_gives)
    }

    /// The statements of `shapes` that call each requirement of `entries`, the interfaces that the
    /// value `var` of the type `ty` conforms to, with the lines they print. A type with two
    /// conformances to one interface picks a call by the type of its result.
    fn direct_calls(
        declared: &[Shape],
        entries: &[Conformed],
        var: &str,
        ty: &str,
        calls: &mut Calls,
    ) {
        for entry in entries {
            let again = entries
                .iter()
                .filter(|e| e.interface == entry.interface)
                .count()
                > 1;
            for requirement in &declared[entry.interface].requirements {
                if again {
                    let picked = requirement.picked_call(var, entry.arg, &mut calls.marks);
                    if let Some((lines, marks)) = picked {
                        calls.extend(lines);
                        calls.runs(&marks, ty);
                    }
                } else {
                    let (lines, marks) = requirement.call(var, entry.arg, &mut calls.marks);
                    calls.extend(lines);
                    calls.runs(&marks, ty);
                    if calls.changes(ty, [requirement]) {
                        let n = take(&mut calls.marks);
                        calls.expect_kept(n, true);
                        calls.push(format!("print(\"@d{n} {{{var} == {ty}.A}}\")"));
                        // The next call, and the generic functions after them, get `A` again.
                        calls.push(format!("{var} = {ty}.A"));
                    }
                }
            }
        }
    }

    /// `fn shapes()`, which runs `calls`. Records where `program` holds each bound site. The sites
    /// of `calls` come in the order of their lines.
    fn write_shapes(&mut self, calls: Calls) {
        let Calls {
            lines,
            sites,
            gap,
            mut move_mistake,
            ..
        } = calls;
        let mut sites = sites.into_iter().peekable();
        self.w.text("fn shapes() ");
        self.w.open();
        // The lines of `gap_forms` are one block of known text between the other lines.
        self.shape_lines(&lines, 0..gap.start, &mut sites, &mut move_mistake);
        let (before, after) = (gap.start, gap.end);
        self.known_text(|g| {
            g.shape_lines(&lines, before..after, &mut sites, &mut move_mistake);
        });
        self.shape_lines(&lines, after..lines.len(), &mut sites, &mut move_mistake);
        self.w.close();
        self.w.line();
    }

    /// The lines `range` of `lines`, each on a line of its own in `shapes`.
    fn shape_lines(
        &mut self,
        lines: &[String],
        range: std::ops::Range<usize>,
        sites: &mut std::iter::Peekable<std::vec::IntoIter<(usize, BoundSite)>>,
        move_mistake: &mut Option<(usize, std::ops::Range<usize>)>,
    ) {
        for line in range {
            self.w.line();
            let start = self.w.out.program.len();
            self.w.text(&lines[line]);
            if let Some((at_line, span)) = move_mistake.as_ref()
                && *at_line == line
            {
                let abs = start + span.start..start + span.end;
                let error = abs.start;
                self.w.record(super::mistake::MistakeSite {
                    kind: super::mistake::Kind::UseAfterMove,
                    at: abs,
                    error,
                    function: None,
                });
                *move_mistake = None;
            }
            while let Some((_, site)) = sites.next_if(|(at, _)| *at == line) {
                self.bound_sites.push(BoundSite {
                    at: start + site.at.start..start + site.at.end,
                    ..site
                });
            }
        }
    }

    /// `fn later<k><T: bound, U>(_a: T, ...)`, whose other seven parameters are `[T]`, `T?`,
    /// `H<k><T>`, `[T?]`, `T?`, `[T?]` and `Two<..>`, in an order that the draws choose. Gives the
    /// statement of `shapes` that calls it with `value`, one of `values`, for `_a`, which is the
    /// bound site. The other arguments name `T` in the ways that #283 broke, each level of the
    /// fix for it in turn:
    /// - a value or a bare hole: `[same(value)]`, `H<k>(v: value)`, `none_of()` and `[none_of()]`;
    /// - a call whose type comes only from its context, in another call: `same(none_of())`;
    /// - the same in a context that holds `T` in a type: `same([none_of()])`;
    /// - a call, `pair()`, whose one type parameter meets `T` and the free `U`. A draw puts them
    ///   in either order: `Two<[T], [U]>` or `Two<[U], [T]>`.
    ///
    /// When `value` breaks the bound, they must report nothing more.
    fn later(&mut self, k: usize, bound: &str, values: &[String], calls: &mut Calls) {
        let value = &values[self.pick(values.len())];
        let pair = if self.pick(2) == 0 {
            "Two<[T], [U]>"
        } else {
            "Two<[U], [T]>"
        };
        let mut rest = vec![
            ("_b: [T]".to_string(), format!("[same({value})]")),
            ("_c: T?".to_string(), "none_of()".to_string()),
            (format!("_d: H{k}<T>"), format!("H{k}(v: {value})")),
            ("_e: [T?]".to_string(), "[none_of()]".to_string()),
            ("_f: T?".to_string(), "same(none_of())".to_string()),
            ("_g: [T?]".to_string(), "same([none_of()])".to_string()),
            (format!("_h: {pair}"), "pair()".to_string()),
        ];
        for at in 0..rest.len() {
            let swap = at + self.pick(rest.len() - at);
            rest.swap(at, swap);
        }
        let (params, args): (Vec<String>, Vec<String>) = rest.into_iter().unzip();
        self.w.text(&format!(
            "fn later{k}<T: {bound}, U>(_a: T, {}) -> i64 {{ 1 }}",
            params.join(", ")
        ));
        self.w.line();
        let after = format!(", {})", args.join(", "));
        calls.site(
            &format!("let _ = later{k}("),
            value,
            &after,
            bound,
            NO_BOUND,
        );
    }

    /// The generic functions `lang_eq<T: Eq>`, `lang_ord<T: Ord>` and `lang_display<T: Display>`,
    /// whose bodies use the operators that the bounds give and call nothing else, and the
    /// statements of `shapes` that call each with types that conform: the compiler writes those
    /// conformances. With `enum_value`, `shapes` also calls `lang_eq` on an enum, which has `Eq`
    /// when its payloads do. The class `Ranked` writes its `Eq` and `Ord`, and `shapes` compares
    /// it directly and inside an array, an optional and an enum payload, and calls the generated
    /// `eq` and `less` of a number. `is` runs in `lang_same<T: AnyObject>`, on a `T?` in
    /// `lang_held`, and through `Pinned`, an interface that inherits `AnyObject`, in `lang_pinned`.
    /// `lang_both<T: Display & Eq>` prints and compares one `T` in one body. None of it takes a
    /// byte.
    /// Writes the statements into `calls`. Each statement holds at most one bound site.
    fn language_bounds(&mut self, enum_value: bool, calls: &mut Calls) {
        for (name, bound, body) in [
            (
                "eq",
                "Eq",
                "if x == x && !(x != x) && x.eq(x) { 1 } else { 1 }",
            ),
            (
                "ord",
                "Ord",
                "if x < x || x >= x || x.less(x) { 2 } else { 2 }",
            ),
            (
                "display",
                "Display",
                "if x.to_string() == \"\" || \"{x:#}\" != \"\" { 3 } else { 3 }",
            ),
        ] {
            self.w.text(&format!(
                "fn lang_{name}<T: {bound}>(x: T) -> i64 {{ {body} }}"
            ));
            self.w.line();
        }
        self.w.text(
            "struct Ranked: Eq, Ord {\n    r: i64\n    fn eq(self, other: Self) -> bool { self.r == other.r }\n    fn less(self, other: Self) -> bool { self.r < other.r }\n}\nenum Choice {\n    One(Ranked)\n    Nothing\n}\ninterface Pinned {}\nstruct Anchor: Pinned {}\nfn lang_pinned<T: Pinned>(_a: T, _b: T) -> bool { true }\nfn lang_both<T: Display & Eq>(x: T) -> i64 {\n    print(x)\n    if x == x { 4 } else { 4 }\n}",
        );
        self.w.line();
        for (function, arg, bound) in [
            ("lang_eq", "[1, 2]", "Eq"),
            ("lang_eq", "\"a\"", "Eq"),
            ("lang_ord", "1.5", "Ord"),
            ("lang_ord", "'c'", "Ord"),
        ] {
            calls.site(&format!("let _ = {function}("), arg, ")", bound, NO_BOUND);
        }
        // `Display` alone has no site: every type conforms to it.
        for line in [
            "let _ = lang_display(true)",
            "let _ = lang_display([\"a\"])",
            "let _ = lang_display(Choice.Nothing)",
            "let _ = 5.to_string() == \"5\" && \"{[1, 2]}\" == [1, 2].to_string()",
            "let _ = \"{[1, 2]:#}\" == [1, 2].to_string()",
            "let rank_a = Ranked(r: 1)",
            "let rank_b = Ranked(r: 2)",
            "let rank_m: Ranked? = rank_b",
            "let _ = rank_a == rank_b || rank_a != rank_b",
            "let _ = rank_a < rank_b && rank_a >= rank_b",
            "let _ = [rank_a] == [rank_b]",
            "let _ = rank_m == rank_m",
            "let _ = rank_m == None",
            "let _ = Choice.One(rank_a) == Choice.One(rank_b)",
            "let _ = [rank_a].contains(rank_b)",
            "let _ = rank_a.eq(rank_b) || rank_a.less(rank_b)",
            "assert(true)",
            "assert(true, \"ok\")",
            "assert(1 == 1)",
            "assert(1 != 2)",
            "assert(1 < 2)",
            "assert(1 <= 1)",
            "assert(2 > 1)",
            "assert(2 >= 2)",
            "assert(r\"a\" == \"a\")",
            "assert(rank_m != None)",
            "assert(rank_a == rank_a)",
            "assert(rank_a < rank_b)",
        ] {
            calls.push(line);
        }
        // Joined calls hold one site each: the first call. The second call stays as it is.
        calls.site(
            "let _ = lang_eq(",
            "rank_a",
            ") + lang_ord(rank_b)",
            "Eq",
            NO_BOUND,
        );
        calls.site(
            "let _ = lang_both(",
            "rank_a",
            ") + lang_both([1, 2])",
            "Display & Eq",
            NO_BOUND,
        );
        calls.push("let anchor = Anchor()");
        calls.site(
            "let _ = lang_pinned(",
            "anchor",
            ", anchor)",
            "Pinned",
            "true",
        );
        calls.push("let _ = 5.eq(5) || 1.5.less(2.5)");
        self.result_bounds(calls);
        if enum_value {
            calls.site("let _ = lang_eq(", "N0.A", ")", "Eq", NO_BOUND);
        }
    }

    /// Declares `lang_error`, `lang_convert`, `LangErr` and result helpers exercising `T | E`,
    /// `??`, optional-result fallback lift, `if let Ok`, `match`, `let _ =`, and `.source()`.
    fn result_bounds(&mut self, calls: &mut Calls) {
        self.w.text(
            "fn lang_error<T: Error>(x: T) -> i64 {\n    if x.to_string() == \"\" {\n        5\n    } else if let _s = x.source() {\n        5\n    } else {\n        5\n    }\n}\nfn lang_convert<T: Convert<string>>(x: T) -> string { x.convert() }\nenum LangErr: Error {\n    Failed(msg: string)\n}\nextend LangErr: Convert<string> {\n    fn convert(self) -> string { self.to_string() }\n}\nfn lang_res_str(ok: bool) -> i64 | string {\n    if ok { 1 } else { Err(\"bad\") }\n}\nfn lang_res_err(ok: bool) -> i64 | LangErr {\n    if ok { 2 } else { Err(LangErr.Failed(msg: \"err\")) }\n}\nfn lang_res_opt(ok: bool) -> i64? | string {\n    if ok { Some(1) } else { Err(\"none\") }\n}",
        );
        self.w.line();
        calls.site("let _ = lang_error(", "\"e\"", ")", "Error", NO_BOUND);
        calls.site(
            "let _ = lang_error(",
            "LangErr.Failed(msg: \"x\")",
            ")",
            "Error",
            NO_BOUND,
        );
        calls.site(
            "let _ = lang_convert(",
            "LangErr.Failed(msg: \"x\")",
            ")",
            "Convert<string>",
            NO_BOUND,
        );
        for line in [
            "let _ = LangErr.Failed(msg: \"x\").source()",
            "let _ = lang_res_str(false)",
            "let _ = lang_res_err(true)",
            "let _ = lang_res_str(true) ?? 0",
            "let _ = lang_res_err(false) ?? 0",
            "let lang_zero: i64 = 0",
            "let _ = lang_res_opt(false) ?? lang_zero",
            "let _ = if let Ok(lang_v) = lang_res_str(true) { lang_v } else { 0 }",
            "let _ = match lang_res_err(false) { Ok(lang_v) => lang_v; Err(_) => 0 }",
        ] {
            calls.push(line);
        }
    }

    /// Declares `AnyStep` with `mut self` requirements. Calls them through `any AnyStep` on a
    /// struct with a counted `string` field, an enum and a class. Covers unshared calls, shared
    /// copies, a `mut` argument, an array element and a struct field. Draws no byte.
    fn any_mut_self(&mut self, calls: &mut Calls) {
        self.w.text(
            "interface AnyStep {\n    fn step(mut self)\n    fn step_out(mut self, mut out: i64)\n    fn value(self) -> i64\n}\nstruct StepBox: AnyStep {\n    n: i64\n    tag: string\n    fn step(mut self) {\n        self.n += 1\n    }\n    fn step_out(mut self, mut out: i64) {\n        self.n += 1\n        out = self.n\n    }\n    fn value(self) -> i64 {\n        self.n\n    }\n}\nenum StepEnum: AnyStep {\n    Val(i64)\n    fn step(mut self) {\n        match self {\n            StepEnum.Val(v) => {\n                self = StepEnum.Val(v + 1)\n            }\n        }\n    }\n    fn step_out(mut self, mut out: i64) {\n        match self {\n            StepEnum.Val(v) => {\n                self = StepEnum.Val(v + 1)\n                out = v + 1\n            }\n        }\n    }\n    fn value(self) -> i64 {\n        match self {\n            StepEnum.Val(v) => v\n        }\n    }\n}\nstruct StepObj: AnyStep {\n    n: i64\n    fn step(mut self) {\n        self.n += 1\n    }\n    fn step_out(mut self, mut out: i64) {\n        self.n += 1\n        out = self.n\n    }\n    fn value(self) -> i64 {\n        self.n\n    }\n}\nstruct StepHolder {\n    item: any AnyStep\n}",
        );
        self.w.line();
        for (line, printed) in [
            (
                "let mut step_solo: any AnyStep = StepBox(n: 1, tag: \"s\")",
                None,
            ),
            ("step_solo.step()", None),
            ("{step_solo.value()}", Some("2")),
            (
                "let step_orig: any AnyStep = StepBox(n: 10, tag: \"c\")",
                None,
            ),
            ("let mut step_copy = step_orig", None),
            ("let mut step_out0 = 0", None),
            ("step_copy.step_out(mut step_out0)", None),
            ("{step_orig.value()}", Some("10")),
            ("{step_copy.value()}", Some("11")),
            ("{step_out0}", Some("11")),
            ("let step_eorig: any AnyStep = StepEnum.Val(20)", None),
            ("let mut step_ecopy = step_eorig", None),
            ("step_ecopy.step()", None),
            ("{step_eorig.value()}", Some("20")),
            ("{step_ecopy.value()}", Some("21")),
            ("let step_corig: any AnyStep = StepObj(n: 30)", None),
            ("let mut step_ccopy = step_corig", None),
            ("step_ccopy.step()", None),
            ("{step_corig.value()}", Some("30")),
            ("{step_ccopy.value()}", Some("31")),
            (
                "let mut step_list: [any AnyStep] = [StepBox(n: 40, tag: \"a\"), StepObj(n: 50)]",
                None,
            ),
            ("step_list[0].step()", None),
            ("step_list[1].step()", None),
            ("{step_list[0].value()}", Some("41")),
            ("{step_list[1].value()}", Some("51")),
            (
                "let mut step_holder = StepHolder(item: StepBox(n: 60, tag: \"h\"))",
                None,
            ),
            ("step_holder.item.step()", None),
            ("{step_holder.item.value()}", Some("61")),
            ("print(step_orig)", None),
        ] {
            match printed {
                Some(value) => {
                    let n = take(&mut calls.marks);
                    calls.push(format!("print(\"@d{n} {line}\")"));
                    calls.expected.push(format!("@d{n} {value}"));
                }
                None => calls.push(line),
            }
        }
    }

    /// Declares `ScNode` and emits present and `None` `?.` writes, compound writes, and
    /// `mut self` calls on structs, boxed optionals, and `(any AnyStep)?`. Reuses `AnyStep` and
    /// `StepBox` from `any_mut_self`. Draws no byte.
    fn safe_chain_values(&mut self, calls: &mut Calls) {
        self.w.text(
            "struct ScNode {\n    v: i64\n    next: ScNode?\n    fn bump(mut self) {\n        self.v += 1\n    }\n}",
        );
        self.w.line();
        for (line, printed) in [
            ("let mut sc_opt: StepBox? = StepBox(n: 1, tag: \"a\")", None),
            ("let mut sc_none: StepBox? = None", None),
            ("sc_opt?.n = 2", None),
            ("sc_none?.n = 9", None),
            ("sc_opt?.n += 3", None),
            ("sc_none?.n += 3", None),
            ("sc_opt?.step()", None),
            ("sc_none?.step()", None),
            ("{sc_opt?.n ?? 0}", Some("6")),
            ("{sc_none?.n ?? 0}", Some("0")),
            (
                "let sc_orig = ScNode(v: 10, next: ScNode(v: 20, next: ScNode(v: 30, next: None)))",
                None,
            ),
            ("let mut sc_copy = sc_orig", None),
            ("sc_copy.next?.v = 21", None),
            ("sc_copy.next?.v += 4", None),
            ("sc_copy.next?.bump()", None),
            ("sc_copy.next?.next?.v = 31", None),
            ("sc_copy.next?.next?.v += 4", None),
            ("sc_copy.next?.next?.bump()", None),
            ("{sc_orig.next?.v ?? 0}", Some("20")),
            ("{sc_copy.next?.v ?? 0}", Some("26")),
            ("{sc_orig.next?.next?.v ?? 0}", Some("30")),
            ("{sc_copy.next?.next?.v ?? 0}", Some("36")),
            ("let mut sc_end = ScNode(v: 30, next: None)", None),
            ("sc_end.next?.v = 99", None),
            ("sc_end.next?.v += 1", None),
            ("sc_end.next?.bump()", None),
            ("sc_end.next?.next?.v = 99", None),
            ("sc_end.next?.next?.v += 1", None),
            ("sc_end.next?.next?.bump()", None),
            ("{sc_end.next?.v ?? 0}", Some("0")),
            ("{sc_end.next?.next?.v ?? 0}", Some("0")),
            (
                "let mut sc_any: (any AnyStep)? = StepBox(n: 40, tag: \"k\")",
                None,
            ),
            ("let mut sc_any_none: (any AnyStep)? = None", None),
            ("sc_any?.step()", None),
            ("sc_any_none?.step()", None),
            ("{sc_any?.value() ?? 0}", Some("41")),
            ("{sc_any_none?.value() ?? 0}", Some("0")),
            (
                "let sc_any_orig: (any AnyStep)? = StepBox(n: 50, tag: \"o\")",
                None,
            ),
            ("let mut sc_any_copy = sc_any_orig", None),
            ("sc_any_copy?.step()", None),
            ("{sc_any_orig?.value() ?? 0}", Some("50")),
            ("{sc_any_copy?.value() ?? 0}", Some("51")),
        ] {
            match printed {
                Some(value) => {
                    let n = take(&mut calls.marks);
                    calls.push(format!("print(\"@d{n} {line}\")"));
                    calls.expected.push(format!("@d{n} {value}"));
                }
                None => calls.push(line),
            }
        }
    }

    /// Declares move-only structs, a container, an enum, an interface, and helpers.
    /// Exercises `NoCopy`, `move`, `move self`, branches, loops, read bindings,
    /// `pop`/`is_empty`, `exchange`, dynamic `any` calls, and a `UseAfterMove` site.
    /// Draws no byte.
    #[expect(
        clippy::too_many_lines,
        reason = "each statement of the move-only shape list stays in one place"
    )]
    fn move_only_values(&mut self, calls: &mut Calls) {
        self.w.text(
            "struct MvFile: NoCopy {\n    name: string\n    fn size(self) -> i64 {\n        self.name.len()\n    }\n    fn close(move self) -> i64 {\n        self.name.len()\n    }\n}\nstruct MvBox {\n    file: MvFile\n    tag: string\n}\nstruct MvOptHolder {\n    file: MvFile?\n}\nenum MvState {\n    Open(MvFile)\n    Closed\n}\nenum MvOr {\n    Left(MvFile)\n    Right(i64, MvFile)\n}\ninterface MvSeen {\n    fn seen(self, f: MvFile) -> i64\n}\nstruct MvReader: MvSeen {\n    prefix: i64\n    fn seen(self, f: MvFile) -> i64 {\n        self.prefix + f.size()\n    }\n}\nstruct MvOtherReader: MvSeen {\n    bonus: i64\n    fn seen(self, f: MvFile) -> i64 {\n        self.bonus + f.size()\n    }\n}\nfn mv_open(name: string) -> MvFile {\n    MvFile(name: name)\n}\nfn mv_take(move f: MvFile) -> i64 {\n    f.close()\n}\nfn mv_read(f: MvFile) -> i64 {\n    f.size()\n}\nfn mv_mut_pair(a: MvFile, mut n: i64, move b: MvFile) -> i64 {\n    n += a.size()\n    n + b.close()\n}\nfn mv_touch(mut f: MvFile) {\n    f.name = \"{f.name}!\"\n}\nfn mv_opt(ok: bool, name: string) -> MvFile? {\n    if ok { mv_open(name) } else { None }\n}\nfn mv_opt_size(h: MvOptHolder?) -> i64 {\n    h?.file?.size() ?? 0\n}\nfn mv_check_let_else(opt: MvFile?) -> i64 {\n    let f = opt else { return -1 }\n    f.size()\n}",
        );
        self.w.line();
        let dead = super::mistake::DEAD_MOVE_LOCAL;
        let read_line = "let mv_live_read = mv_read(mv_b)";
        let col = read_line
            .find("mv_b")
            .expect("read_line should contain mv_b");
        for (line, printed, is_uam_site) in [
            (format!("let {dead} = mv_open(\"ab\")"), None, false),
            ("let mv_b = mv_open(\"cde\")".to_string(), None, false),
            (format!("let mv_c = mv_take(move {dead})"), None, false),
            (read_line.to_string(), None, true),
            ("{mv_c + mv_live_read}".to_string(), Some("5"), false),
            ("let mv_d = mv_b.close()".to_string(), None, false),
            ("{mv_d}".to_string(), Some("3"), false),
            (
                "let mut mv_box = MvBox(file: mv_open(\"xy\"), tag: \"t\")".to_string(),
                None,
                false,
            ),
            (
                "let mv_from_field = mv_take(move mv_box.file)".to_string(),
                None,
                false,
            ),
            ("mv_box.file = mv_open(\"wxyz\")".to_string(), None, false),
            (
                "let mv_field_after = mv_read(mv_box.file)".to_string(),
                None,
                false,
            ),
            (
                "{mv_from_field + mv_field_after} {mv_box.tag}".to_string(),
                Some("6 t"),
                false,
            ),
            ("let mv_cond = [1].len() == 1".to_string(), None, false),
            ("let mv_pick_a = mv_open(\"a\")".to_string(), None, false),
            ("let mv_pick_b = mv_open(\"bb\")".to_string(), None, false),
            (
                "let mv_chosen = if mv_cond { move mv_pick_a } else { move mv_pick_b }".to_string(),
                None,
                false,
            ),
            ("let mut mv_slot = move mv_chosen".to_string(), None, false),
            ("let mut mv_loop_sum = 0".to_string(), None, false),
            ("let mut mv_steps = 2".to_string(), None, false),
            (
                "loop {\n        if mv_steps == 0 { break }\n        mv_steps -= 1\n        mv_loop_sum += mv_take(move mv_slot)\n        mv_slot = mv_open(\"zzz\")\n    }".to_string(),
                None,
                false,
            ),
            ("mv_loop_sum += mv_slot.close()".to_string(), None, false),
            ("{mv_loop_sum}".to_string(), Some("7"), false),
            (
                "let mut mv_files: [MvFile] = [mv_open(\"p\"), mv_open(\"qq\")]".to_string(),
                None,
                false,
            ),
            ("let mut mv_for_sum = 0".to_string(), None, false),
            (
                "for mv_item in mv_files {\n        mv_for_sum += mv_read(mv_item)\n    }"
                    .to_string(),
                None,
                false,
            ),
            (
                "let mv_maybe: MvFile? = mv_opt(true, \"rrr\")".to_string(),
                None,
                false,
            ),
            (
                "let mv_if_let = if let mv_f = mv_maybe { mv_read(mv_f) } else { 0 }".to_string(),
                None,
                false,
            ),
            (
                "let mv_else_val = mv_check_let_else(mv_maybe)".to_string(),
                None,
                false,
            ),
            (
                "let mv_st = MvState.Open(mv_open(\"ssss\"))".to_string(),
                None,
                false,
            ),
            (
                "let mv_matched = match mv_st {\n        MvState.Open(mv_inner) => mv_read(mv_inner)\n        MvState.Closed => 0\n    }".to_string(),
                None,
                false,
            ),
            (
                "{mv_for_sum + mv_if_let + mv_else_val + mv_matched}".to_string(),
                Some("13"),
                false,
            ),
            (
                "let mv_empty_before = mv_files.is_empty()".to_string(),
                None,
                false,
            ),
            ("let mv_popped = mv_files.pop()".to_string(), None, false),
            (
                "let mv_pop_len = if let mv_pf = mv_popped { mv_pf.size() } else { 0 }"
                    .to_string(),
                None,
                false,
            ),
            ("let _ = mv_files.pop()".to_string(), None, false),
            (
                "let mv_empty_after = mv_files.is_empty()".to_string(),
                None,
                false,
            ),
            (
                "{mv_empty_before} {mv_pop_len} {mv_empty_after}".to_string(),
                Some("false 2 true"),
                false,
            ),
            ("let mut mv_ex1 = mv_open(\"1\")".to_string(), None, false),
            ("let mv_ex2 = mv_open(\"2222\")".to_string(), None, false),
            (
                "let mv_old = exchange(mut mv_ex1, move mv_ex2)".to_string(),
                None,
                false,
            ),
            (
                "let mv_ex_res = mv_ex1.close() + mv_old.close()".to_string(),
                None,
                false,
            ),
            ("{mv_ex_res}".to_string(), Some("5"), false),
            (
                "let mv_seen_a: any MvSeen = MvReader(prefix: 10)".to_string(),
                None,
                false,
            ),
            (
                "let mv_seen_b: any MvSeen = MvOtherReader(bonus: 20)".to_string(),
                None,
                false,
            ),
            (
                "let mv_dyn = if mv_cond { mv_seen_a } else { mv_seen_b }".to_string(),
                None,
                false,
            ),
            ("let mv_dyn_arg = mv_open(\"vv\")".to_string(), None, false),
            (
                "let mv_dyn_res = mv_dyn.seen(mv_dyn_arg)".to_string(),
                None,
                false,
            ),
            ("{mv_dyn_res}".to_string(), Some("12"), false),
            (
                "let mv_or = MvOr.Right(5, mv_open(\"oo\"))".to_string(),
                None,
                false,
            ),
            (
                "let mv_or_res = match move mv_or {\n        MvOr.Left(f) | MvOr.Right(_, f) => mv_take(move f)\n    }".to_string(),
                None,
                false,
            ),
            (
                "let mut mv_idx_files: [MvFile] = [mv_open(\"mm\"), mv_open(\"nn\")]".to_string(),
                None,
                false,
            ),
            ("let mv_pair_extra = mv_open(\"k\")".to_string(), None, false),
            ("let mut mv_counter = 1".to_string(), None, false),
            (
                "let mv_pair_res = if mv_idx_files.len() > 0 {\n        mv_mut_pair(mv_idx_files[mv_steps % mv_idx_files.len()], mut mv_counter, move mv_pair_extra)\n    } else {\n        mv_pair_extra.close()\n    }".to_string(),
                None,
                false,
            ),
            ("mv_touch(mut mv_idx_files[0])".to_string(), None, false),
            (
                "let mv_opt_arr: [MvFile?] = [mv_open(\"zz\")]".to_string(),
                None,
                false,
            ),
            (
                "let mv_elem_opt = if let f = mv_opt_arr[0] { f.size() } else { 0 }".to_string(),
                None,
                false,
            ),
            (
                "let mv_opt_h: MvOptHolder? = MvOptHolder(file: mv_open(\"qqqq\"))".to_string(),
                None,
                false,
            ),
            (
                "let mv_chain_res = mv_opt_size(mv_opt_h)".to_string(),
                None,
                false,
            ),
            (
                "{mv_or_res} {mv_pair_res} {mv_chain_res} {mv_counter} {mv_elem_opt}".to_string(),
                Some("2 4 4 3 2"),
                false,
            ),
        ] {
            if is_uam_site {
                calls.move_mistake = Some((calls.lines.len(), col..col + "mv_b".len()));
            }
            match printed {
                Some(value) => {
                    let n = take(&mut calls.marks);
                    calls.push(format!("print(\"@d{n} {line}\")"));
                    calls.expected.push(format!("@d{n} {value}"));
                }
                None => calls.push(line),
            }
        }
    }

    /// Declares named functions, a generic identity, optional/enum/array/struct storage, and
    /// `@noinline` helpers across plain, `mut`, and `move` modes.
    /// Exercises `ast::TypeKind::Function`, `types::TypeKind::Function`, `tir::ExprKind::FuncRef`,
    /// and `tir::ExprKind::CallValue`. Draws no byte.
    #[expect(
        clippy::too_many_lines,
        reason = "each statement of the function-value shape list stays in one place"
    )]
    fn function_values(&mut self, calls: &mut Calls) {
        self.w.text(
            r"struct FnFile: NoCopy {
    fd: i64
    tag: string
}
struct FnButton {
    on_click: (() -> i64)?
}
struct FnTarget {
    on_click: () -> i64
}
enum FnCmd {
    Run(() -> i64)
    Quit
}
struct FnHolder {
    base: i64
    cb: (mut FnHolder) -> i64
}
fn fv_set_first(mut xs: [i64]) {
    if xs.len() > 0 {
        xs[0] = 9
    }
}
fn fv_id<T>(x: T) -> T {
    x
}
fn fv_inc(x: i64) -> i64 {
    x + 1
}
fn fv_dbl(x: i64) -> i64 {
    x * 2
}
fn fv_ping() -> i64 {
    7
}
fn fv_replace_self(mut h: FnHolder) -> i64 {
    h.cb = fv_alt_cb
    h.base + 1
}
fn fv_alt_cb(mut h: FnHolder) -> i64 {
    h.base + 100
}
fn fv_pick(flag: bool) -> (i64) -> i64 {
    if flag {
        return fv_inc
    }
    fv_dbl
}
fn fv_read(f: FnFile) -> i64 {
    f.fd + f.tag.len()
}
fn fv_alt_read(f: FnFile) -> i64 {
    f.fd
}
fn fv_bump(mut f: FnFile) -> i64 {
    f.fd += 10
    f.fd
}
fn fv_alt_bump(mut f: FnFile) -> i64 {
    f.fd
}
fn fv_close(move f: FnFile) -> i64 {
    f.fd + f.tag.len()
}
fn fv_alt_close(move f: FnFile) -> i64 {
    f.fd
}
fn fv_take_i(move n: i64) -> i64 {
    n * 3
}
fn fv_alt_take_i(move n: i64) -> i64 {
    n
}
fn fv_borrow_len(s: string) -> i64 {
    s.len()
}
fn fv_own_len(s: string) -> i64 {
    let kept = s
    kept.len()
}
@noinline
fn fv_call_read(cb: (FnFile) -> i64, f: FnFile) -> i64 {
    cb(f)
}
@noinline
fn fv_call_bump(cb: (mut FnFile) -> i64, mut f: FnFile) -> i64 {
    cb(mut f)
}
@noinline
fn fv_call_close(cb: (move FnFile) -> i64, move f: FnFile) -> i64 {
    cb(move f)
}
@noinline
fn fv_call_take_i(cb: (move i64) -> i64, n: i64) -> i64 {
    cb(n)
}
@noinline
fn fv_call_str(cb: (string) -> i64, s: string) -> i64 {
    cb(s)
}",
        );
        self.w.line();
        for (line, printed) in [
            ("let fv_real = [1].len() == 1", None),
            ("let fv_tag = if fv_real { \"c\" } else { \"d\" }", None),
            ("let mut fv_xs = [1, 2]", None),
            ("let fv_setter: (mut [i64]) -> unit = fv_set_first", None),
            ("fv_setter(mut fv_xs)", None),
            ("{fv_xs} {fv_setter}", Some("[9, 2] <(mut [i64]) -> unit>")),
            ("let fv_gi: (i64) -> i64 = fv_id", None),
            ("{fv_gi(41)} {fv_gi}", Some("41 <(i64) -> i64>")),
            ("let fv_ops: [(i64) -> i64] = [fv_inc, fv_dbl]", None),
            ("let fv_f0 = fv_ops[0]", None),
            ("let fv_f1 = fv_ops[1]", None),
            ("{fv_f0(10)} {fv_f1(10)}", Some("11 20")),
            ("let fv_btn = FnButton(on_click: fv_ping)", None),
            ("let fv_none_btn = FnButton(on_click: None)", None),
            ("let fv_opt_on: (() -> i64)? = fv_btn.on_click", None),
            ("let fv_opt_off: (() -> i64)? = fv_none_btn.on_click", None),
            (
                "let fv_opt_hit = if let fv_click = fv_btn.on_click { fv_click() } else { 0 }",
                None,
            ),
            (
                "{fv_opt_on == None} {fv_opt_on != None} {fv_opt_off == None} {fv_opt_hit}",
                Some("false true true 7"),
            ),
            (
                "let fv_target: FnTarget? = FnTarget(on_click: fv_ping)",
                None,
            ),
            ("let fv_empty_target: FnTarget? = None", None),
            ("let fv_chain_hit = fv_target?.on_click() ?? 0", None),
            ("let fv_chain_miss = fv_empty_target?.on_click() ?? 0", None),
            ("let fv_cmd = FnCmd.Run(fv_ping)", None),
            (
                "let fv_cmd_val = if let FnCmd.Run(fv_run) = fv_cmd { fv_run() } else { 0 }",
                None,
            ),
            ("let _ = FnCmd.Quit", None),
            ("{fv_chain_hit} {fv_chain_miss} {fv_cmd_val}", Some("7 0 7")),
            ("let mut fv_cur = fv_pick(fv_real)", None),
            (
                "let fv_cur_a = fv_cur({\n        fv_cur = fv_dbl\n        5\n    })",
                None,
            ),
            ("let fv_cur_b = fv_cur(5)", None),
            ("{fv_cur_a} {fv_cur_b}", Some("6 10")),
            (
                "let mut fv_h = FnHolder(base: 7, cb: fv_replace_self)",
                None,
            ),
            ("let fv_h1 = fv_h.cb(mut fv_h)", None),
            ("let fv_h2 = fv_h.cb(mut fv_h)", None),
            ("{fv_h1} {fv_h2}", Some("8 107")),
            ("let mut fv_f = FnFile(fd: 5, tag: \"ab\" + fv_tag)", None),
            (
                "let fv_read_cb: (FnFile) -> i64 = if fv_real { fv_read } else { fv_alt_read }",
                None,
            ),
            (
                "let fv_read_sum = fv_call_read(fv_read_cb, fv_f) + fv_call_read(fv_read_cb, fv_f)",
                None,
            ),
            (
                "let fv_bump_cb: (mut FnFile) -> i64 = if fv_real { fv_bump } else { fv_alt_bump }",
                None,
            ),
            ("let fv_bump_res = fv_call_bump(fv_bump_cb, mut fv_f)", None),
            ("let fv_fd_after = fv_f.fd", None),
            (
                "let fv_close_cb: (move FnFile) -> i64 = if fv_real { fv_close } else { fv_alt_close }",
                None,
            ),
            (
                "let fv_close_a = fv_call_close(fv_close_cb, move fv_f)",
                None,
            ),
            (
                "let fv_close_b = fv_call_close(fv_close_cb, FnFile(fd: 3, tag: \"x\" + fv_tag))",
                None,
            ),
            (
                "{fv_read_sum} {fv_bump_res} {fv_fd_after} {fv_close_a} {fv_close_b}",
                Some("16 15 15 18 5"),
            ),
            (
                "let fv_take_cb: (move i64) -> i64 = if fv_real { fv_take_i } else { fv_alt_take_i }",
                None,
            ),
            ("let fv_n = 10", None),
            ("let fv_ti_a = fv_call_take_i(fv_take_cb, fv_n)", None),
            ("let fv_ti_b = fv_call_take_i(fv_take_cb, move fv_n)", None),
            ("{fv_ti_a} {fv_ti_b}", Some("30 30")),
            ("let fv_str = fv_tag + \"y\"", None),
            (
                "let fv_borrow_cb: (string) -> i64 = if fv_real { fv_borrow_len } else { fv_own_len }",
                None,
            ),
            (
                "let fv_own_cb: (string) -> i64 = if fv_real { fv_own_len } else { fv_borrow_len }",
                None,
            ),
            ("let fv_str_a = fv_call_str(fv_borrow_cb, fv_str)", None),
            ("let fv_str_b = fv_call_str(fv_own_cb, fv_str)", None),
            ("{fv_str_a} {fv_str_b} {fv_str}", Some("2 2 cy")),
        ] {
            match printed {
                Some(value) => {
                    let n = take(&mut calls.marks);
                    calls.push(format!("print(\"@d{n} {line}\")"));
                    calls.expected.push(format!("@d{n} {value}"));
                }
                None => calls.push(line),
            }
        }
    }

    /// Declares capturing and capture-free closures, `mut` and `move` closure parameters, `_`
    /// parameters, and closure storage in arrays, optional fields, and enums.
    /// Exercises `ast::ExprKind::Closure` and `tir::ExprKind::Closure`. Draws no byte.
    #[expect(
        clippy::too_many_lines,
        reason = "each statement of the closure shape list stays in one place"
    )]
    fn closures(&mut self, calls: &mut Calls) {
        self.w.text(
            r"struct ClPoint {
    x: i64
    y: i64
}
fn cl_adder(k: i64) -> (i64) -> i64 {
    x => x + k
}
fn cl_apply_twice(f: (i64) -> i64, x: i64) -> i64 {
    f(f(x))
}
fn cl_walk(mut acc: i64, f: (mut i64, i64) -> unit) -> i64 {
    for n in [1, 2, 3] {
        f(mut acc, n)
    }
    acc
}
@noinline
fn cl_call_pair(f: (i64, i64) -> i64, a: i64, b: i64) -> i64 {
    f(a, b)
}",
        );
        self.w.line();
        for (line, printed) in [
            ("let cl_real = [1].len() == 1", None),
            ("let cl_tag = if cl_real { \"c\" } else { \"d\" }", None),
            ("let cl_zero = () => 7", None),
            ("let cl_typed = (x: i64) => x * 2", None),
            ("let cl_wild_one: (i64) -> i64 = _ => 42", None),
            ("let cl_wild_pair = (_, y: i64) => y + 1", None),
            (
                "let cl_maybe = (c: bool) => {\n        if c {\n            return None\n        }\n        1\n    }",
                None,
            ),
            (
                "{cl_zero()} {cl_typed(6)} {cl_wild_one(9)} {cl_call_pair(cl_wild_pair, 3, 4)} {cl_maybe(true)} {cl_maybe(false)}",
                Some("7 12 42 5 None 1"),
            ),
            ("let mut cl_base = 10", None),
            ("let cl_pt = ClPoint(x: 2, y: 3)", None),
            ("let cl_str = \"hi\" + cl_tag", None),
            (
                "let cl_cap = x => x + cl_base + cl_pt.x + cl_pt.y + cl_str.len()",
                None,
            ),
            ("cl_base = 99", None),
            (
                "{cl_cap(1)} {cl_base} {cl_apply_twice(cl_adder(5), 1)}",
                Some("19 99 11"),
            ),
            ("let mut cl_acc = 0", None),
            (
                "cl_acc = cl_walk(mut cl_acc, (mut acc, n) => acc += n)",
                None,
            ),
            (
                "let cl_ops: [(i64) -> i64] = [cl_adder(2), x => x * 3]",
                None,
            ),
            ("let cl_o0 = cl_ops[0]", None),
            ("let cl_o1 = cl_ops[1]", None),
            ("let cl_btn = FnButton(on_click: () => cl_acc)", None),
            (
                "let cl_btn_v = if let cl_click = cl_btn.on_click { cl_click() } else { 0 }",
                None,
            ),
            ("let cl_cmd = FnCmd.Run(() => cl_acc + 1)", None),
            (
                "let cl_cmd_v = if let FnCmd.Run(cl_run) = cl_cmd { cl_run() } else { 0 }",
                None,
            ),
            (
                "{cl_acc} {cl_o0(4)} {cl_o1(4)} {cl_btn_v} {cl_cmd_v}",
                Some("6 6 12 6 7"),
            ),
            ("let cl_bonus = 2", None),
            ("let mut cl_f = FnFile(fd: 7, tag: \"xy\" + cl_tag)", None),
            (
                "let cl_read_cb: (FnFile) -> i64 = if cl_real { file => file.fd + file.tag.len() + cl_bonus } else { file => file.fd }",
                None,
            ),
            ("let cl_read_v = fv_call_read(cl_read_cb, cl_f)", None),
            (
                "let cl_bump_cb: (mut FnFile) -> i64 = if cl_real { (mut file) => {\n        file.fd += cl_bonus\n        file.fd\n    } } else { (mut file) => file.fd }",
                None,
            ),
            ("let cl_bump_v = fv_call_bump(cl_bump_cb, mut cl_f)", None),
            ("let cl_fd_v = cl_f.fd", None),
            (
                "let cl_close_cb: (move FnFile) -> i64 = if cl_real { (move file) => file.fd + file.tag.len() + cl_bonus } else { (move file) => file.fd }",
                None,
            ),
            (
                "let cl_close_v = fv_call_close(cl_close_cb, move cl_f)",
                None,
            ),
            (
                "let cl_take_cb: (move i64) -> i64 = if cl_real { (move k) => k * 3 + cl_bonus } else { (move k) => k }",
                None,
            ),
            ("let cl_take_v = fv_call_take_i(cl_take_cb, 4)", None),
            (
                "{cl_read_v} {cl_bump_v} {cl_fd_v} {cl_close_v} {cl_take_v}",
                Some("12 9 9 14 14"),
            ),
        ] {
            match printed {
                Some(value) => {
                    let n = take(&mut calls.marks);
                    calls.push(format!("print(\"@d{n} {line}\")"));
                    calls.expected.push(format!("@d{n} {value}"));
                }
                None => calls.push(line),
            }
        }
    }

    /// Declares interface extensions, head-disjoint associated-type bindings, copyable and
    /// move-only iterators, an `Iterable`, and `Range<i64>` uses.
    /// Exercises `ast::AssocBinding`, `extend I`, `Iterator`/`Iterable`, `$ArrayIter<T>`,
    /// `Range<T>`, `$type_name<T>()`, and `for` over iterators. Draws no byte.
    #[expect(
        clippy::too_many_lines,
        reason = "each statement of the iterator and extension shape list stays in one place"
    )]
    fn iterators_and_extensions(&mut self, calls: &mut Calls) {
        self.w.text(
            r#"interface ItGreet {
    fn tag(self) -> string
}
extend ItGreet {
    fn loud(self) -> string {
        self.tag() + "!"
    }
}
struct ItA: ItGreet {
    name: string
    fn tag(self) -> string {
        self.name
    }
}
struct ItShow: Display {
    name: string
    fn to_string(self) -> string {
        let mut xs: [ItShow] = [self]
        xs.push(self)
        xs[0].name
    }
}
struct ItShowWrap {
    s: ItShow
}
struct ItWrap<T>: Iterable {
    type Item = i64
    type Iter = ItCount
    items: [T]
    fn iter(self) -> ItCount {
        ItCount(cur: 0, end: self.items.len())
    }
}
interface ItBox {
    type Item
    fn get(self) -> Item
}
extend ItBox<Item = i64> {
    fn doubled(self) -> i64 {
        self.get() * 2
    }
}
extend ItBox<Item = string> {
    fn doubled(self) -> i64 {
        self.get().len()
    }
}
struct ItNumBox: ItBox {
    type Item = i64
    v: i64
    fn get(self) -> i64 {
        self.v
    }
}
struct ItStrBox: ItBox {
    type Item = string
    s: string
    fn get(self) -> string {
        self.s
    }
}
fn it_box_read<B: ItBox<Item = i64>>(b: B) -> i64 {
    b.get()
}
struct ItCount: Iterator {
    type Item = i64
    cur: i64
    end: i64
    fn next(mut self) -> i64? {
        if self.cur >= self.end {
            return None
        }
        let v = self.cur
        self.cur += 1
        v
    }
}
struct ItBag: Iterable {
    type Item = i64
    type Iter = ItCount
    n: i64
    fn iter(self) -> ItCount {
        ItCount(cur: 0, end: self.n)
    }
}
struct ItOnce: NoCopy, Iterator {
    type Item = i64
    v: i64
    used: bool
    fn next(mut self) -> i64? {
        if self.used {
            return None
        }
        self.used = true
        self.v
    }
}
fn it_total<I: Iterator<Item = i64>>(it: I) -> i64 {
    let mut cur = it
    let mut s = 0
    while let x = cur.next() {
        s += x
    }
    s
}
fn it_first<S: Iterable<Item = i64>>(s: S) -> i64? {
    let mut it = s.iter()
    it.next()
}"#,
        );
        self.w.line();
        for (line, printed) in [
            ("let it_a = ItA(name: \"hi\")", None),
            ("let it_any: any ItGreet = it_a", None),
            (
                "{it_a.loud()} {it_any.loud()} {ItShowWrap(s: ItShow(name: \"ok\"))}",
                Some("hi! hi! ItShowWrap(s: ok)"),
            ),
            ("let it_nb = ItNumBox(v: 6)", None),
            ("let it_sb = ItStrBox(s: \"abc\")", None),
            (
                "{it_nb.doubled()} {it_sb.doubled()} {it_box_read(it_nb)}",
                Some("12 3 6"),
            ),
            ("let it_r = 0..3", None),
            ("let mut it_rm = 1..=3", None),
            ("let it_rm_first = it_rm.next() ?? -1", None),
            (
                "{it_r.to_string()} {it_rm_first} {it_rm}",
                Some("0..3 1 2..=3"),
            ),
            ("let it_xs = [10, 20, 30, 40]", None),
            ("let it_s = \"abcdef\"", None),
            ("let mut it_one = 2..=2", None),
            ("let _ = it_one.next()", None),
            (
                "{it_xs[it_r]} {it_s[it_r]} {it_s.get(it_r) ?? \"none\"} {it_xs[it_one]} {it_s.get(it_one) ?? \"none\"}",
                Some("[10, 20, 30] abc abc [] "),
            ),
            ("let mut it_ai = it_xs.iter()", None),
            ("let it_ai_first = it_ai.next() ?? -1", None),
            (
                "{it_ai.to_string()} {it_ai_first}",
                Some("<iterator of i64> 10"),
            ),
            ("let it_c = ItCount(cur: 1, end: 4)", None),
            ("let mut it_sum1 = 0", None),
            ("for it_v in it_c { it_sum1 += it_v }", None),
            ("let mut it_sum2 = 0", None),
            ("for it_v in it_c { it_sum2 += it_v }", None),
            ("let mut it_rsum = 0", None),
            (
                "it_lbl: for it_v in it_r { if it_v == 1 { continue it_lbl }; it_rsum += it_v }",
                None,
            ),
            ("let mut it_bsum = 0", None),
            ("for it_v in ItBag(n: 4) { it_bsum += it_v }", None),
            ("let mut it_open = []", None),
            (
                "for it_v in ItWrap(items: it_open) { it_bsum += it_v }",
                None,
            ),
            ("it_open.push(1)", None),
            ("let mut it_osum = 0", None),
            (
                "for it_v in ItOnce(v: 7, used: false) { it_osum += it_v }",
                None,
            ),
            ("let it_once = ItOnce(v: 8, used: false)", None),
            ("for it_v in move it_once { it_osum += it_v }", None),
            (
                "{it_sum1} {it_sum2} {it_rsum} {it_bsum} {it_osum} {it_total(it_c)} {it_first(it_c) ?? -1}",
                Some("6 6 2 6 15 6 1"),
            ),
            ("let mut it_m = it_xs.map(x => x + 1)", None),
            ("let mut it_f = it_xs.filter(x => x > 10)", None),
            ("let mut it_t = it_xs.take(2)", None),
            ("let mut it_tw = it_xs.take_while(x => x < 30)", None),
            ("let it_opts: [i64?] = [Some(5), None, Some(6)]", None),
            ("let mut it_fs = it_opts.filter_some()", None),
            (
                "{it_m.to_string()} {it_f.to_string()} {it_t.to_string()} {it_tw.to_string()} {it_fs.to_string()}",
                Some(
                    "<iterator of i64> <iterator of i64> <iterator of i64> <iterator of i64> <iterator of i64>",
                ),
            ),
            (
                "{it_m.count()} {it_f.any(x => x == 20)} {it_t.all(x => x > 0)} {it_tw.find(x => x == 20) ?? -1} {it_fs.fold(0, (a, x) => a + x)} {it_t.to_array()}",
                Some("4 true true 20 11 [10, 20]"),
            ),
            (
                "{it_m.next() ?? -1} {it_f.next() ?? -1} {it_t.next() ?? -1} {it_tw.next() ?? -1} {it_fs.next() ?? -1}",
                Some("11 20 10 10 5"),
            ),
            ("let it_i8: [i8] = [1, 2]", None),
            ("let it_i16: [i16] = [1, 2]", None),
            ("let it_i32: [i32] = [1, 2]", None),
            ("let it_i64: [i64] = [1, 2]", None),
            ("let it_u8: [u8] = [1, 2]", None),
            ("let it_u16: [u16] = [1, 2]", None),
            ("let it_u32: [u32] = [1, 2]", None),
            ("let it_u64: [u64] = [1, 2]", None),
            ("let it_f32: [f32] = [1.0, 2.0]", None),
            ("let it_f64: [f64] = [1.0, 2.0]", None),
            (
                "{it_i8.sum()} {it_i16.sum()} {it_i32.sum()} {it_i64.sum()} {it_u8.sum()} {it_u16.sum()} {it_u32.sum()} {it_u64.sum()} {it_f32.sum()} {it_f64.sum()}",
                Some("3 3 3 3 3 3 3 3 3.0 3.0"),
            ),
        ] {
            match printed {
                Some(value) => {
                    let n = take(&mut calls.marks);
                    calls.push(format!("print(\"@d{n} {line}\")"));
                    calls.expected.push(format!("@d{n} {value}"));
                }
                None => calls.push(line),
            }
        }
    }

    /// Declares the interfaces `Seen` and `Heard`, which inherits `AnyObject`, the classes `Eye`
    /// and `Ear` that conform to them and the enum `Beam` that conforms to `Seen`, so that `any
    /// Seen` and `any Heard` hold objects: the functions `any_see`, `any_make` and `any_hear`
    /// take, return and compare interface values. The statements of `shapes` convert an object in
    /// each place a conversion is made, call through an array element, an optional, a parameter
    /// and a call result, and print and compare the values. An enum, a number, a `string` and a
    /// `char` convert too, each into a box, to `any Seen` and to `any Display`. The interfaces
    /// have no `Self` and no generic method, so they can be `any`. `any_never<S: Seen>() -> S`
    /// takes `S` only from its context, `any Seen` and `(any Seen)?`, in a branch that does not
    /// run: the call meets the bound with the payload of the optional. `Seen` has a requirement
    /// `put` with a `mut` parameter, and `shapes` calls it through an array element, through `??`,
    /// through `any_fill<S: Seen>` and, with `exchange`, through `any_swap<S: Seen>`, each with a
    /// class and an enum; each call prints the value that it wrote. None of it takes a byte.
    fn any_values(&mut self, calls: &mut Calls) {
        self.w.text(
            "interface Seen {\n    fn seen(self) -> i64\n    fn put(self, mut n: i64)\n}\ninterface Heard {\n    fn echo(self, n: i64) -> i64\n}\nstruct Eye: Seen {\n    v: i64\n    fn seen(self) -> i64 { self.v }\n    fn put(self, mut n: i64) { n = self.v }\n}\nstruct Ear: Heard {\n    fn echo(self, n: i64) -> i64 { n }\n}\nenum Beam: Seen {\n    Wide(i64)\n    fn seen(self) -> i64 {\n        match self {\n            Beam.Wide(n) => n\n        }\n    }\n    fn put(self, mut n: i64) {\n        match self {\n            Beam.Wide(k) => { n = k }\n        }\n    }\n}\nfn any_see(x: any Seen) -> i64 { x.seen() }\nfn any_make() -> any Seen { Eye(v: 5) }\nfn any_put(x: any Seen, mut n: i64) { x.put(mut n) }\nfn any_fill<S: Seen>(s: S, mut n: i64) { s.put(mut n) }\nfn any_swap<S: Seen>(mut s: S, u: S) -> i64 {\n    let _ = exchange(mut s, u)\n    s.seen()\n}\nfn any_never<S: Seen>() -> S { panic(\"any_never runs only in a branch that is not taken\") }\nfn any_hear(x: any Heard, y: any Heard) -> i64 {\n    if x.echo(1) == y.echo(1) { x.echo(1) } else { x.echo(2) }\n}",
        );
        self.w.line();
        for line in [
            "let eyes: [any Seen] = [Eye(v: 1), Eye(v: 2)]",
            "let _ = eyes[0].seen() + any_see(eyes[1]) + any_see(Eye(v: 3))",
            "let eye: (any Seen)? = Eye(v: 4)",
            "let _ = (eye ?? any_make()).seen()",
            "if eyes.len() > 2 {\n        let _lost: (any Seen)? = any_never()\n        let _gone: any Seen = any_never()\n    }",
            "let ear: any Heard = Ear()",
            "let _ = any_hear(ear, Ear()) + any_hear(ear, ear) + ear.echo(0)",
            "print(eyes[0])",
            "let beam: any Seen = Beam.Wide(6)",
            "let _ = beam.seen() + any_see(Beam.Wide(7))",
            "let beams: [any Seen] = [Eye(v: 8), Beam.Wide(9)]",
            "let _ = beams[1].seen() + any_see(beams[0])",
            "let shown: [any Display] = [\"s\", 'c', 5, Beam.Wide(1)]",
            "print(shown)",
        ] {
            calls.push(line);
        }
        // `put` writes the value of its receiver. A printed text comes with the value it prints:
        // the objects that `beams`, `eye`, `any_fill` and `any_swap` reach.
        for (line, printed) in [
            ("let mut put0 = 0", None),
            ("beams[1].put(mut put0)", None),
            ("{put0}", Some("9")),
            ("any_put(eye ?? any_make(), mut put0)", None),
            ("{put0}", Some("4")),
            ("any_fill(Beam.Wide(12), mut put0)", None),
            ("{put0}", Some("12")),
            ("any_fill(Eye(v: 13), mut put0)", None),
            ("{put0}", Some("13")),
            ("let mut swapped = Eye(v: 14)", None),
            ("{any_swap(mut swapped, Eye(v: 15))}", Some("15")),
            ("{swapped.seen()}", Some("15")),
            ("let mut wide = Beam.Wide(16)", None),
            ("{any_swap(mut wide, Beam.Wide(17))}", Some("17")),
            ("{wide.seen()}", Some("17")),
        ] {
            match printed {
                Some(value) => {
                    let n = take(&mut calls.marks);
                    calls.push(format!("print(\"@d{n} {line}\")"));
                    calls.expected.push(format!("@d{n} {value}"));
                }
                None => calls.push(line),
            }
        }
    }

    /// Declares helpers for `fail`, `?` on result and optional, `??` on results, `?? fail`, and
    /// `let ... else` on a result. Draws no byte.
    fn fail_values(&mut self, calls: &mut Calls) {
        self.w.text(
            r#"enum FailErr: Error {
    Bad(string)
}
fn fail_ok(n: i64) -> i64 | FailErr {
    if n < 0 {
        fail FailErr.Bad("negative")
    }
    n
}
fn fail_try_res(n: i64) -> i64 | FailErr {
    let v = fail_ok(n)?
    v + 1
}
fn fail_try_opt(x: i64?) -> i64? {
    let v = x?
    Some(v + 1)
}
fn fail_coalesce(n: i64) -> i64 | string {
    let opt: i64? = if n < 0 { None } else { Some(n) }
    opt ?? fail "missing"
}
fn fail_let_else(n: i64) -> i64 {
    let Ok(v) = fail_ok(n) else {
        return 0
    }
    v
}"#,
        );
        self.w.line();
        for line in [
            "let _fail_a = fail_try_res(1) ?? 0",
            "let _fail_b = fail_try_res(-1) ?? 9",
            "let _fail_c = fail_try_opt(Some(1)) ?? 0",
            "let _fail_d = fail_try_opt(None) ?? 0",
            "let _fail_e = fail_coalesce(2) ?? 0",
            "let _fail_f = fail_coalesce(-1) ?? 7",
            "let _fail_g = fail_let_else(3)",
            "let _fail_h = fail_let_else(-1)",
        ] {
            calls.push(line);
        }
    }

    /// Declares the classes `PushTally`, `PushHolder` and `AppendField`, the enum `PushKind` and
    /// the function `twice_set`. It writes the statements of `shapes` that reach the checks no
    /// other rule reaches (`known_gaps.txt` lists the rest). Each form has a fixed text and makes
    /// no draw, so it moves nothing that a later seed writes. `Generated::plain` leaves out the
    /// declarations and the statements, so the older keys still show that the random rules run.
    /// The forms are:
    /// - `push` of a class, called on a local, a local that holds an optional, an element and a
    ///   field;
    /// - `push` of a class through `?.`, on a field that holds an optional;
    /// - `push` of an enum variant, a method of the enum. The receiver is a value, because
    ///   `rooted` gives false for it. No key marks this line: `enum_method_named_push` in
    ///   `tests/run` holds the rule, and the stdout that `a_failure_should_print_the_program`
    ///   pins holds the line;
    /// - a `loop` that gives a `u8?` and then a literal, in a `let` with no written type;
    /// - a `loop` whose `break` of `T` widens to the `T?` of the loop;
    /// - a `loop` where a `break` in an inner loop gives the outer loop `None`;
    /// - a call with two `mut` arguments that are elements of one array (`twice_set` for literal
    ///   indexes, `pair_take` for run-time indexes on a counted array);
    /// - a `string` field that appends to itself with `+=` and with `a.f = a.f + e`;
    /// - a `match` with an arm that no value reaches (W0006), a statement with an unnecessary `;`
    ///   (W0007), and an unused expression value (W0004, `Checker::emit_unused`). The checker
    ///   accepts a warning in a generated program;
    /// - an open integer literal added to an `f64` (`Table::closed_int`);
    /// - an open empty array formatted and added before a string push settles it
    ///   (`finish_deferred_formats`, `finish_deferred_ops`);
    /// - a `unit` function that returns a `unit` call (`unify_unit_return`);
    /// - the generic forms of `GENERIC_GAP_ITEMS` that the joins bullet below does not list, each
    ///   for the points of the checker in `GAP_POINTS` (`coverage.rs`):
    ///   - `gap_chain`: a bound that waits for a later parameter, and one that names an earlier;
    ///   - `GapPicker`, with `gap_take`: a method with written type arguments, and two
    ///     conformances that answer it;
    ///   - `gap_two`: two bounds that answer one method;
    ///   - `GapCell`: two `extend` blocks that the overlap test resolves together;
    ///   - `GapLists`: an optional alias as a path and as a pattern;
    ///   - `GapStep`, `GapOn` and `GapAt`: an associated type bound in a recursive class;
    ///   - `GapRack`: a list that inherits through an `extend` block;
    ///   - `gap_wait` and `gap_wide`: a parameter that waits for an unbound type, and one that
    ///     is optional under a hint;
    ///   - `GapAlias`, `GapAnyOf` and `GapItem`: an alias body that keeps a check;
    ///   - `GapFnBox`: an open generic struct that calls a function field (`function_field`).
    /// - the forms of `ANY_GAP_ITEMS` that the joins bullet below does not list. Each is for the
    ///   points of the checker in `GAP_POINTS` or the joins in `JOIN_ORDERS`. Each value is on
    ///   the branch that runs:
    ///   - `is` with an `any` on each side;
    ///   - `gap_none`: a `Some` and a `None` before an `any` branch;
    ///   - `gap_kept`: a `Some` of an object under a hint of a `Some` of another object;
    ///   - `gap_looped`: a loop of two objects beside an `any`;
    ///   - `gap_hinted`: a branch that joins an array of two objects with an array of `any`;
    ///   - `gap_beside`: array elements beside an `any`;
    ///   - `gap_none_back`, `gap_kept_back`, `gap_looped_back`, `gap_hinted_back` and
    ///     `gap_beside_back`: the same five joins with their members in the other order, so
    ///     that the join-order check also swaps them back (`JOIN_ORDERS` in `coverage.rs`);
    ///   - a literal beside a `u8` and beside a generic call of it, in each order, and
    ///     `gap_kind`: an `any` beside the optional of a struct that conforms, in each order;
    ///   - `gap_shown` and `gap_boxed`: `dbg`, of an enum too, and an `any` conversion in a
    ///     generic function;
    /// - the forms of `LOWERING_GAP_ITEMS`, each for the points of lowering and of the runtime in
    ///   `LOWERING_POINTS` (`coverage.rs`):
    ///   - `gap_flip`: a `match` that takes a boxed variant apart and builds one;
    ///   - `GapLayered`: `==` on a variant that holds `Self??`;
    ///   - `GapHen` and `GapEgg`: two classes that hold each other;
    ///   - `"a b".words().len()`: the word count of a string;
    ///   - `gap_sorted`: a chain of three operands in a generic function, with `T` fixed to
    ///     `string`;
    ///   - `gap_cells`: a consuming `match` with `Some(x)` under a boxed optional field;
    ///   - `gap_tail`: a self call in tail position that passes a named argument;
    ///   - `gap_move_show`: a function value that wraps an owned move-only parameter;
    ///   - `GapOwnShow`: written `Display` and `Eq` methods that own a counted parameter;
    ///   - `GapAcc`: a `mut self` `any` call with a non-simple owned argument after a move-only
    ///     read (`prelude_operand`);
    /// - a `never` part of a string, as a statement on a branch that does not run;
    /// - the forms of joins and of type inference, each for a function that `tests/run`
    ///   reaches and no drawn rule does (`make fuzz-gaps`). Each has a point in `GAP_POINTS`
    ///   (`coverage.rs`): the function in the brackets. `gap_wrapped` has none, because `gap_put`
    ///   reaches `obligation_breaks` too:
    ///   - `gap_open`: a generic call that takes its type from an `any` beside it (`settle_open`);
    ///   - `gap_wrapped`: a call whose bound `T: GapSeen` waits for the `GapOwl??` beside it, so
    ///     that `T` becomes `GapOwl` (`obligation_breaks`);
    ///   - `gap_fnone() == gap_unit()`: a `unit` beside an open `T?` (`open_any`);
    ///   - `gap_nothing`: a generic method that waits for its type in an argument (`own_params`);
    ///   - `gap_bump`: a call whose bound takes a type argument (`unknown_param`);
    ///   - `gap_put`: an argument at an associated type that the join decides (`put_back`);
    ///   - `gap_some`: `Some`, under an optional context, around a method call that picks by
    ///     context (`Makes::some`).
    /// - the forms of member-bearing interface bounds, each for the functions of the checker that
    ///   resolve such a bound on demand (`tests/run/assoc_later_bound.sisu` reaches them). Each has
    ///   a point in `GAP_POINTS` (`coverage.rs`):
    ///   - `gap_members`: an associated type whose bound names `Self.A.Item` before the
    ///     bound of `A` (`assoc_entry_matches`);
    ///   - `gap_scored`: a parameter of an interface whose bound names `Self.A.Item`
    ///     (`resolve_deferred_self_entry`).
    ///
    /// `main` takes `gap_args` in the programs of `MAIN_ARGS_GATE`. `open_main` and
    /// `print_gap_args` write it.
    ///
    /// Each loop counts down from one and a `break` ends it, in at most two passes.
    /// An index is a literal.
    #[expect(
        clippy::too_many_lines,
        reason = "each form is one line of the list, so the forms read in one place"
    )]
    fn gap_forms(&mut self, calls: &mut Calls) {
        self.known_text(|g| {
            g.w.text(
                "struct PushTally {\n    total: i64\n    fn push(self, x: i64) -> i64 {\n        self.total + x\n    }\n}\nstruct PushHolder {\n    held: PushTally?\n    kept: PushTally\n}\nstruct AppendField {\n    text: string\n}\nenum PushKind {\n    One\n    fn push(self, x: i64) -> i64 { x }\n}\nfn twice_set(mut a: i64, _b: i64, mut c: i64) {\n    a += 10\n    c += 20\n}\nfn pair_take(mut a: [i64], mut b: [i64], mut c: [i64]) {\n    a.push(1)\n    b.push(2)\n    c.push(3)\n}\nfn gap_unit_noop() {}\nfn gap_return_unit() {\n    return gap_unit_noop()\n}",
            );
            g.w.line();
            g.w.text(GENERIC_GAP_ITEMS);
            g.w.line();
            g.w.text(ANY_GAP_ITEMS);
            g.w.line();
            g.w.text(LOWERING_GAP_ITEMS);
            g.w.line();
        });
        let first = calls.lines.len();
        for line in [
            "let mut tally = PushTally(total: 3)",
            "print(tally.push(1))",
            "let mut maybe: PushTally? = tally",
            "print(maybe?.push(1) ?? 9)",
            "let mut tallies = [tally]",
            "print(tallies[0].push(1))",
            "let mut holder = PushHolder(held: PushTally(total: 0), kept: PushTally(total: 0))",
            "print(holder.kept.push(1))",
            "print(holder.held?.push(1) ?? 9)",
            "print(PushKind.One.push(2))",
            "let opt_byte: u8? = 200",
            "let joined = ({\n        let mut left = 1\n        loop {\n            if left == 0 { break opt_byte }\n            left -= 1\n            break 6\n        }\n    })",
            "print(joined ?? 0)",
            "let widened: i64? = ({\n        let mut left = 1\n        loop {\n            if left == 0 { break 3 }\n            left -= 1\n            break None\n        }\n    })",
            "print(widened ?? 4)",
            "let crossed: string? = ({\n        let mut left = 1\n        outer: loop {\n            if left == 0 { break \"a\" }\n            left -= 1\n            let mut inner = 1\n            loop {\n                if inner == 0 { break }\n                inner -= 1\n                break outer None\n            }\n        }\n    })",
            "print(crossed ?? \"b\")",
            "let mut slots = [1, 2]",
            "twice_set(mut slots[0], 0, mut slots[1])",
            "print(slots)",
            "let mut pair_rows = [[0], [1], [2]]",
            "let mut pair_k = 2",
            "while pair_k > 0 {\n        pair_k -= 1\n        let pair_i = 0\n        let pair_j = pair_k\n        let pair_m = pair_k + 1\n        if pair_rows.len() > 0 {\n            pair_take(mut pair_rows[pair_i % pair_rows.len()], mut pair_rows[pair_j % pair_rows.len()], mut pair_rows[pair_m % pair_rows.len()])\n        }\n    }",
            "print(pair_rows)",
            "let mut appended = AppendField(text: \"a\")",
            "appended.text += \"b\"",
            "appended.text = appended.text + \"c\"",
            "print(appended.text)",
            "let arm = slots.len()",
            "let dead = match arm {\n        _ => 1\n        2 => 2\n    }",
            "print(dead);",
            "print(gap_chain(GapPair(k: 5), GapCount(n: 6), GapTwice(k: 7)))",
            "let picker = GapPicker()",
            "print(gap_take(picker.pick<i64>(1), GapKept(d: 9))[0].d)",
            "print(gap_two(picker))",
            "let held: GapCell<i64> = GapCell(value: 7)",
            "let number: i64 = held.convert()",
            "print(number)",
            "print(gap_lists(GapLists<i64>.Some([4])))",
            "print(GapAt<GapOn<GapEnd>>(v: 1).v)",
            "print(gap_same(GapRack(v: GapNum(n: 1))))",
            "print(gap_wait(gap_empty(), gap_result()))",
            "let wide: u8? = gap_wide(1, Some(Some(2)))",
            "print(wide ?? 0)",
            "let bound: GapAlias<GapMade> = GapBound(value: GapMade())",
            "print(bound.value.shown())",
            "let any_of: GapAnyOf<i64> = GapOne()",
            "print(any_of.of())",
            "let items: GapItem<GapName> = [1]",
            "print(items)",
            "let gap_on = [1].len() == 1",
            "let gap_off = !gap_on",
            "let gap_eye: any GapSeen = GapEye(v: 1)",
            "let gap_lone = GapEar()",
            "let gap_ear: any GapHeard = gap_lone",
            "print(gap_ear.loud() == gap_lone.loud())",
            "print(gap_lone.loud() == gap_ear.loud())",
            "let gap_none = match [1].len() {\n        0 => Some(GapEye(v: 3))\n        1 => None\n        _ => gap_eye\n    }",
            "print(gap_saw(gap_none ?? GapLid(v: 3)))",
            "let gap_kept = if gap_off { Some(GapEye(v: 5)) } else { if gap_on { Some(GapLid(v: 6)) } else { gap_eye } }",
            "print(gap_saw(gap_kept ?? gap_eye))",
            "let gap_looped = if gap_off {\n        gap_eye\n    } else {\n        let mut left = 1\n        loop {\n            if left == 0 { break GapEye(v: 11) }\n            left -= 1\n            break GapLid(v: 12)\n        }\n    }",
            "print(gap_saw(gap_looped))",
            "let gap_hinted = if gap_off { [gap_eye] } else { [GapEye(v: 14), GapLid(v: 15)] }",
            "print(gap_saw(gap_hinted[1]))",
            "let gap_beside = [gap_eye, GapEye(v: 17), Some(GapLid(v: 18))]",
            "print(gap_saw(gap_beside[2] ?? gap_eye))",
            "let gap_none_back = match [1].len() {\n        1 => None\n        0 => Some(GapEye(v: 3))\n        _ => gap_eye\n    }",
            "print(gap_saw(gap_none_back ?? GapLid(v: 3)))",
            "let gap_kept_back = if gap_on { if gap_on { Some(GapLid(v: 6)) } else { gap_eye } } else { Some(GapEye(v: 5)) }",
            "print(gap_saw(gap_kept_back ?? gap_eye))",
            "let gap_looped_back = if gap_on {\n        let mut left = 1\n        loop {\n            if left == 0 { break GapLid(v: 12) }\n            left -= 1\n            break GapEye(v: 11)\n        }\n    } else {\n        gap_eye\n    }",
            "print(gap_saw(gap_looped_back))",
            "let gap_hinted_back = if gap_on { [GapEye(v: 14), GapLid(v: 15)] } else { [gap_eye] }",
            "print(gap_saw(gap_hinted_back[1]))",
            "let gap_beside_back = [Some(GapLid(v: 18)), GapEye(v: 17), gap_eye]",
            "print(gap_saw(gap_beside_back[2] ?? gap_eye))",
            "let gap_byte: u8 = 7",
            "print(if gap_on { gap_byte } else { 1 })",
            "print(if gap_on { 1 } else { gap_byte })",
            "print(if gap_on { 1 } else { gap_id(gap_byte) })",
            "print(if gap_on { gap_id(gap_byte) } else { 1 })",
            "let gap_kind = [gap_eye, Some(GapOwl(v: 2))]",
            "print(gap_kind.len())",
            "let gap_kind_back = [Some(GapOwl(v: 3)), gap_eye]",
            "print(gap_kind_back.len())",
            "print(gap_shown(21))",
            "print(gap_boxed(GapEye(v: 22)).seen())",
            "if gap_off { \"a{panic(\"gap\")}\" }",
            "print(gap_depth(gap_flip(GapTerm.Neg(GapTerm.Num(1)))))",
            "print(GapLayered.Next(Some(Some(GapLayered.End))) == GapLayered.Next(None))",
            "let gap_hen = GapHen(egg: GapEgg(_hen: None))",
            "print(gap_hen.egg == None)",
            "print(\"a b\".words().len())",
            "print(gap_sorted(\"a\", \"b\", \"c\"))",
            "print(gap_cells(GapRun.Cell(\"x\", Some(GapRun.Cell(\"y\", None)))))",
            "print(gap_tail(\"t\", 2))",
            "let gap_owl: any GapSeen = GapOwl(v: 1)",
            "let gap_open = if gap_off { gap_owl } else { gap_pick(GapFin(v: 2), GapOwl(v: 3)) }",
            "print(gap_open.seen())",
            "let gap_owls: GapOwl?? = Some(Some(GapOwl(v: 4)))",
            "let gap_wrapped = if gap_off { gap_owls } else { gap_unseen() }",
            "print(gap_wrapped == None)",
            "print(gap_fnone() == gap_unit())",
            "let gap_nothing: i64? = gap_pick(GapSw().nothing(), 1)",
            "print(gap_nothing ?? 0)",
            "let mut gap_slot = GapSlot(v: 1)",
            "print(gap_bump(mut gap_slot))",
            "print(gap_slot.v)",
            "let gap_bit: GapBit? = if gap_off { GapBit(v: true) } else { None }",
            "print([gap_put(loop { break true }), gap_bit].len())",
            "print(gap_members(GapMembered(), GapOut(k: 99)))",
            "print(gap_scored(GapScored(), GapOut(k: 7)))",
            "let gap_some_opt: i64?? = gap_some(Some(GapGet().get(5)))",
            "print(if let Some(v) = gap_some_opt { v ?? 0 } else { 0 })",
            "let _ = 1 + 1.5",
            "1 + 2",
            "let _gap_lit: [i64] = gap_pick([GapCell<i64>(value: 7).convert(); 2], [1])",
            "let mut gap_open_fmt = []; if false { print(\"{gap_open_fmt[0]:5}\"); print(gap_open_fmt[0] + gap_open_fmt[0]) }; gap_open_fmt.push(\"a\")",
            "gap_return_unit()",
            "let mut gap_fn_box = GapFnBox(xs: [], cb: gap_fn_inc)",
            "let gap_fn_out = gap_fn_box.cb(1)",
            "gap_fn_box.xs.push(\"a\")",
            "print(\"{gap_fn_out} {gap_fn_box.xs.len()}\")",
            "let gap_move_cb: (GapMoveRes) -> string = if gap_on { gap_move_show } else { gap_move_show_alt }",
            "let gap_move_good = GapMoveRes.Good(f: GapMoveFile(name: \"a\" + if gap_on { \"b\" } else { \"c\" }))",
            "let gap_move_bad = GapMoveRes.Bad(s: \"d\" + if gap_on { \"e\" } else { \"f\" })",
            "print(\"{gap_call_move_show(gap_move_cb, gap_move_good)} {gap_call_move_show(gap_move_cb, gap_move_bad)}\")",
            "let gap_own_w1 = GapOwnWrap(b: GapOwnShow(name: \"x\" + if gap_on { \"y\" } else { \"z\" }))",
            "let gap_own_w2 = GapOwnWrap(b: GapOwnShow(name: \"x\" + if gap_on { \"y\" } else { \"z\" }))",
            "print(\"{gap_own_w1} {gap_own_w1 == gap_own_w2}\")",
        ] {
            calls.push(line);
        }
        calls.push("let mut gpm = [GapPushMut(n: 0)]; gpm[0].push(1); let _ = gpm[0].n");
        calls.push("let mut gap_opts: [[i64]?] = [[1]]; gap_opts[0]?.push(2); let _ = gap_opts[0]");
        calls.push("let gap_acc_f = GapMoveFile(name: \"f\"); let mut gap_acc: any GapAcc = GapAccVal(buf: \"\"); gap_acc.add(gap_acc_f, \"a\" + if gap_on { \"b\" } else { \"c\" })");
        calls.gap = first..calls.lines.len();
    }

    /// Declares the interface `Nest`, the class `NestW<T>` and the enum `NestE<T: Nest>`. The
    /// associated type `Item` of `NestW<T>` is `NestE<NestW<T>>`, and the payload of `NestE` is
    /// `T.Item` or `T.Item?`. So the payload of `NestE<NestW<i64>>` is the enum itself, a cycle
    /// that no declared name shows. Declares `nest_depth`, which takes a value apart, and `nest`.
    /// `nest` builds a value of two to four levels, compares it with `==`, prints it and drops
    /// it. Gives the statements of `shapes` that use them. One draw chooses the form of the
    /// payload, and another chooses the depth.
    fn associated_cycle(&mut self) -> Vec<String> {
        let optional = self.pick(2) == 1;
        let depth = 2 + self.pick(3);
        let ty = "NestE<NestW<i64>>";
        let (payload, arm) = if optional {
            (
                "T.Item?",
                "match x {\n            None => 1\n            Some(y) => 1 + nest_depth(y)\n        }",
            )
        } else {
            ("T.Item", "1 + nest_depth(x)")
        };
        self.w.text(&format!(
            "interface Nest {{ type Item }}\nstruct NestW<T>: Nest {{ type Item = NestE<NestW<T>> }}\nenum NestE<T: Nest> {{\n    End\n    A({payload})\n}}\nfn nest_depth(e: {ty}) -> i64 {{\n    match e {{\n        NestE.End => 0\n        NestE.A(x) => {arm}\n    }}\n}}"
        ));
        self.w.line();
        let mut body = format!("let v0: {ty} = NestE.End");
        for level in 1..=depth {
            let below = level - 1;
            write!(body, "\n    let v{level}: {ty} = NestE.A(v{below})")
                .expect("writing to a `String` should succeed");
        }
        let below = depth - 1;
        write!(
            body,
            "\n    print(v{depth})\n    print(v{depth} == v{depth})\n    print(v{depth} == v{below})"
        )
        .expect("writing to a `String` should succeed");
        if optional {
            write!(
                body,
                "\n    let none: {ty} = NestE.A(None)\n    print(none == v1)\n    print(none == none)"
            )
            .expect("writing to a `String` should succeed");
        }
        self.w.text(&format!(
            "fn nest() -> i64 {{\n    {body}\n    nest_depth(v{depth})\n}}"
        ));
        self.w.line();
        vec![
            "let _nest = NestW<i64>()".to_string(),
            "print(nest())".to_string(),
        ]
    }

    /// A generic class `R<k><T>` that conforms to the interface `k`, and to those it inherits,
    /// when `T` does, each in a block with the bound `T: I<k>`; a block for every `T` with a
    /// method that reads the field; and a block for `R<k><i64>` alone. Gives the statements of
    /// `shapes` that use them, with `value`, a value of a type that conforms to `k`: the
    /// conformance holds through the bound of `via<k>`, whose marked statements are `marks`. Its
    /// methods call nothing, so no cycle goes through them, and each interface has one block, so no
    /// two conformances overlap.
    fn generic_extension(
        &mut self,
        k: usize,
        declared: &[Shape],
        (value, marks): (&str, &[Marked]),
        gives: bool,
        calls: &mut Calls,
    ) {
        let class = format!("R{k}");
        self.w.text(&format!("struct {class}<T> "));
        self.w.open();
        self.w.line();
        self.w.text("v: T");
        self.w.close();
        self.w.line();
        let bound = Conformed {
            interface: k,
            arg: declared[k].generic.then_some("i64"),
        };
        for entry in conformed_closure(declared, &[bound]) {
            self.w.text(&format!(
                "extend<T: {}> {class}<T>: {} ",
                bound.written(declared),
                entry.written(declared)
            ));
            self.w.open();
            if let Some(assoc) = &declared[entry.interface].assoc {
                self.w.line();
                self.w.text(&assoc.choice(&format!("{class}<T>")));
            }
            for requirement in &declared[entry.interface].requirements {
                self.w.line();
                self.w
                    .text(&requirement.method(entry.arg, &class, &mut calls.values, false));
            }
            self.w.close();
            self.w.line();
        }
        self.w.text(&format!("extend<T> {class}<T> "));
        self.w.open();
        self.w.line();
        self.w.text("fn top(self) -> T { self.v }");
        self.w.close();
        self.w.line();
        self.w.text(&format!("extend {class}<i64> "));
        self.w.open();
        self.w.line();
        self.w.text("fn solo(self) -> i64 { 1 }");
        self.w.close();
        self.w.line();
        calls.push(format!("let w{k} = {class}(v: {value})"));
        let (before, after, _) = calls.around((&format!("via{k}("), ")"), gives, &class);
        calls.site(
            &before,
            &format!("w{k}"),
            &after,
            &bound.written(declared),
            NO_BOUND,
        );
        calls.runs(marks, &class);
        calls.push(format!("print(w{k}.top().plain())"));
        calls.push(format!("print({class}(v: 1).solo())"));
    }

    /// A class `ty` or an enum, if not `class`, that conforms to the interfaces `roots`: in its
    /// declaration list, which holds the methods, or in a block for each interface it conforms
    /// to, with a plain `extend` block. A type that conforms to one interface twice has the
    /// blocks, as a body holds one method of a name. A method of an enum that meets a requirement
    /// with `mut self` takes `mut self` as often as not. Gives the interfaces it conforms to, and
    /// whether one method takes `mut self`.
    fn conforming_type(
        &mut self,
        class: bool,
        ty: &str,
        roots: &[Conformed],
        declared: &[Shape],
        listed: bool,
        calls: &mut Calls,
    ) -> (Vec<Conformed>, bool) {
        let entries = conformed_closure(declared, roots);
        let mut mutated = false;
        let listed = listed && !repeats(&entries);
        let keyword = if class { "struct" } else { "enum" };
        let conformance = if listed {
            let names: Vec<String> = roots.iter().map(|c| c.written(declared)).collect();
            format!(": {}", names.join(", "))
        } else {
            String::new()
        };
        self.w.text(&format!("{keyword} {ty}{conformance} "));
        self.w.open();
        if listed {
            // The associated types of every interface the list gives, listed or inherited.
            for entry in &entries {
                if let Some(assoc) = &declared[entry.interface].assoc {
                    self.w.line();
                    self.w.text(&assoc.choice(ty));
                }
            }
        }
        self.w.line();
        self.w.text(if class { "v: i64" } else { "A\n    B(i64)" });
        if listed {
            for (requirement, arg) in requirements_of(declared, &entries) {
                let by_mut = !class && requirement.mut_self && self.mut_pick(2) == 1;
                mutated |= by_mut;
                if by_mut {
                    calls
                        .mutating
                        .insert((ty.to_string(), requirement.name.clone()));
                }
                self.w.line();
                self.w
                    .text(&requirement.method(arg, ty, &mut calls.values, by_mut));
            }
        }
        self.w.close();
        self.w.line();
        if !listed {
            for entry in &entries {
                self.w
                    .text(&format!("extend {ty}: {} ", entry.written(declared)));
                self.w.open();
                if let Some(assoc) = &declared[entry.interface].assoc {
                    self.w.line();
                    self.w.text(&assoc.choice(ty));
                }
                for requirement in &declared[entry.interface].requirements {
                    let by_mut = !class && requirement.mut_self && self.mut_pick(2) == 1;
                    mutated |= by_mut;
                    if by_mut {
                        calls
                            .mutating
                            .insert((ty.to_string(), requirement.name.clone()));
                    }
                    self.w.line();
                    self.w
                        .text(&requirement.method(entry.arg, ty, &mut calls.values, by_mut));
                }
                self.w.close();
                self.w.line();
            }
        }
        self.w.text(&format!("extend {ty} "));
        self.w.open();
        self.w.line();
        self.w.text("fn plain(self) -> i64 { 1 }");
        self.w.close();
        self.w.line();
        (entries, mutated)
    }

    /// `fn pick<n><T: I<n>>(_x: T, y: T.A<n>) -> T.A<n> { y }`: the associated type of the
    /// interface `k` as the type of a parameter and of a result, with a call of each requirement on
    /// `y` when the interface bounds the type by itself. Gives the marked statements of the calls.
    fn via_assoc(&mut self, k: usize, declared: &[Shape], calls: &mut Calls) -> Vec<Marked> {
        let assoc = declared[k]
            .assoc
            .as_ref()
            .expect("an interface with an associated type should be picked through");
        let bound = Conformed {
            interface: k,
            arg: declared[k].generic.then_some("i64"),
        };
        let name = &assoc.name;
        self.w.text(&format!(
            "fn pick{k}<T: {}>(_x: T, y: T.{name}) -> T.{name} ",
            bound.written(declared)
        ));
        self.w.open();
        let mut marks = Vec::new();
        let mut result = "y";
        if assoc.bounded {
            // A requirement with `mut self` changes its receiver, which a plain parameter is not.
            // The function gives the copy back, so a caller can see what the calls did to it.
            let receiver = if declared[k].requirements.iter().any(|r| r.mut_self) {
                self.w.line();
                self.w.text("let mut z = y");
                result = "z";
                "z"
            } else {
                "y"
            };
            for requirement in &declared[k].requirements {
                let (lines, called) = requirement.call(receiver, bound.arg, &mut calls.marks);
                for line in lines {
                    self.w.line();
                    self.w.text(&line);
                }
                marks.extend(called);
            }
        }
        self.w.line();
        self.w.text(result);
        self.w.close();
        self.w.line();
        marks
    }

    /// `fn name<T: bounds>(x: T)`, which calls each of `requirements` on `x`. Gives the marked
    /// statements of the calls, in order: each call of `name` runs them all. With a requirement
    /// that takes `mut self`, it calls them on a copy `y` and gives `y` back.
    fn via(
        &mut self,
        name: &str,
        bounds: &str,
        requirements: &[(&Requirement, Option<&'static str>)],
        calls: &mut Calls,
    ) -> Vec<Marked> {
        let param = if requirements.is_empty() { "_x" } else { "x" };
        // A function that calls a requirement with `mut self` gives its copy back, so a caller
        // can see what the call did to it.
        let gives = requirements.iter().any(|(r, _)| r.mut_self);
        let result = if gives { " -> T" } else { "" };
        self.w
            .text(&format!("fn {name}<T: {bounds}>({param}: T){result} "));
        self.w.open();
        // A requirement with `mut self` changes its receiver, which a plain parameter is not.
        let receiver = if requirements.iter().any(|(r, _)| r.mut_self) {
            self.w.line();
            self.w.text("let mut y = x");
            "y"
        } else {
            "x"
        };
        let mut marks = Vec::new();
        for (requirement, arg) in requirements {
            let (lines, called) = requirement.call(receiver, *arg, &mut calls.marks);
            for line in lines {
                self.w.line();
                self.w.text(&line);
            }
            marks.extend(called);
        }
        if gives {
            self.w.line();
            self.w.text(receiver);
        }
        self.w.close();
        self.w.line();
        marks
    }

    /// The most size for a value of `ty` (decision 5): a class object's own, else its floor
    /// and one of `sizes`, an optional's floor that of its payload. 0 for a type without one.
    pub(crate) fn size_for(&mut self, ty: &Ty, sizes: &[u64]) -> u64 {
        let floor = least_size(ty);
        if matches!(ty, Ty::Struct { .. }) || !ty.sized() {
            return floor;
        }
        (floor + sizes[self.pick(sizes.len())]).min(MAX_SIZE)
    }

    /// The smallest value of `ty`, a value type, as a constant expression writes it: what a
    /// function returns at depth 0. Its size is `ty.floor()`.
    pub(crate) fn default(&self, ty: &Ty) -> String {
        #[cfg(test)]
        DEFAULT_CALLS.set(DEFAULT_CALLS.get() + 1);
        match ty {
            Ty::Int(_) => "0".to_string(),
            Ty::Float(_) => "0.0".to_string(),
            Ty::Bool => "false".to_string(),
            Ty::Char => "'a'".to_string(),
            Ty::String => "\"\"".to_string(),
            Ty::Array(_) => "[]".to_string(),
            Ty::Optional(_) => "None".to_string(),
            Ty::Struct { id, .. } => {
                let fields: Vec<String> = self.scope.structs[*id]
                    .fields
                    .iter()
                    .map(|field| format!("{}: {}", field.name, self.default(&field.ty)))
                    .collect();
                format!("{ty}({})", fields.join(", "))
            }
            Ty::Enum { id, .. } => {
                let variant = &self.scope.enums[*id].variants[0];
                let values: Vec<String> = variant.fields.iter().map(|f| self.default(f)).collect();
                format!("{ty}.{}{}", variant.name, payload(&variant.labels, &values))
            }
            Ty::Unit => unreachable!("`unit` has no value"),
        }
    }

    /// A field's or a payload field's type: a type declared before, unless its floor would take
    /// the holder past `MOST`, where an `i64` takes its place.
    pub(crate) fn field_type(&mut self, size: u64) -> Ty {
        let ty = self.any_type();
        if size + ty.floor() > MOST {
            Ty::Int(IntType::I64)
        } else {
            ty
        }
    }

    /// The type of a field of a struct: now and then a `[i64]`, since few structs would hold an
    /// array that a `mut` call names an element of, at any depth. Now and then an array of a
    /// struct with a method that takes `mut self`.
    fn struct_field_type(&mut self, size: u64) -> Ty {
        // A struct with a method that takes `mut self`: one field in six holds an array of it, so
        // a call of that method may name an element of a field.
        let held = (self.scope.funcs.iter()).find_map(|f| {
            f.owner
                .clone()
                .filter(|owner| f.mut_self.is_some() && matches!(owner, Ty::Struct { .. }))
        });
        match (self.pick(6), held) {
            (0, _) => Ty::Array(Box::new(Ty::Int(IntType::I64))),
            (1, Some(owner)) => Ty::Array(Box::new(owner)),
            _ => self.field_type(size),
        }
    }

    /// `struct S { f: T ... fn m(self, ...) ... }`: fields of types declared before, each with a
    /// cap on its size, then methods, which may take and give the struct itself.
    pub(crate) fn class(&mut self) {
        let id = self.scope.structs.len();
        // One struct in three lists `Display`, which the compiler writes, and one in three writes
        // a method `to_string`, which is its `Display`. Neither takes a byte.
        let listed = if id.is_multiple_of(3) {
            ": Display"
        } else {
            ""
        };
        self.w.text(&format!("struct S{id}{listed} "));
        self.w.open();
        let mut fields = Vec::new();
        let mut size = 1;
        for _ in 0..self.pick(MAX_FIELDS + 1) {
            let mut ty = self.field_type(size);
            let mut cap = self.size_for(&ty, &CAPS);
            if size + cap > MOST {
                (ty, cap) = (Ty::Int(IntType::I64), 0);
            }
            size += cap;
            let name = self.scope.fresh("g");
            self.w.line();
            let written = self.spell(&ty);
            self.w.text(&format!("{name}: {written}"));
            fields.push(Field { name, ty, cap });
        }
        self.scope.note_struct(&format!("S{id}"), &fields);
        let ty = Ty::structure(id, size);
        self.scope.structs.push(Struct {
            fields,
            size,
            applied: None,
            inferable: false,
            cycle: None,
        });
        self.scope.types.push(ty.clone());
        for _ in 0..self.pick(MAX_METHODS + 1) {
            if !self.spend(1) {
                break;
            }
            self.w.line();
            self.function(Some(&ty), Takes::Nothing);
        }
        if id % 3 == 1 {
            self.w.line();
            self.w.text("fn to_string(self) -> string { \"k\" }");
        }
        self.w.close();
        self.w.line();
    }

    /// Now and then, up to `MAX_TYPES` structs, and, unless `first`, a pair of structs that hold
    /// each other. They are written from the spare streams with fuel of their own, so no class,
    /// enum or function moves for them.
    fn structs(&mut self, first: bool) {
        for _ in 0..self.mut_pick(MAX_TYPES + 1 - usize::from(first)) {
            let fuel = std::mem::replace(&mut self.fuel, MUT_FUEL);
            self.swap_streams();
            self.structure();
            self.swap_streams();
            self.fuel = fuel;
        }
        if !first && self.mut_pick(2) == 1 {
            let fuel = std::mem::replace(&mut self.fuel, MUT_FUEL);
            self.swap_streams();
            self.struct_pair();
            self.swap_streams();
            self.fuel = fuel;
        }
    }

    /// `struct S { f: T ... fn m(self, ...) ... }`: fields of types declared before, each with a
    /// cap on its size, then methods, which take plain `self` and may give the struct itself.
    /// Every other struct also has a method that takes `mut self`. A struct may list `Display` or
    /// `Eq`, which the compiler writes. One in three writes a method `to_string`, which is its
    /// `Display`, and one in five writes `eq`, which is its `Eq`.
    pub(crate) fn structure(&mut self) {
        let id = self.scope.structs.len();
        // The body goes into a piece, so the header can name what the compiler writes for it.
        let header = self.w.swap(Piece::default());
        self.w.open();
        let mut fields = Vec::new();
        let mut size = 1;
        for _ in 0..self.pick(MAX_FIELDS + 1) {
            let mut ty = self.struct_field_type(size);
            let mut cap = self.size_for(&ty, &CAPS);
            if size + cap > MOST {
                (ty, cap) = (Ty::Int(IntType::I64), 0);
            }
            size += cap;
            let name = self.scope.fresh("g");
            self.w.line();
            let written = self.spell(&ty);
            self.w.text(&format!("{name}: {written}"));
            fields.push(Field { name, ty, cap });
        }
        self.scope.note_struct(&format!("S{id}"), &fields);
        self.scope.structs.push(Struct {
            fields,
            size,
            applied: None,
            inferable: false,
            cycle: None,
        });
        let ty = Ty::structure(id, size);
        self.scope.types.push(ty.clone());
        for _ in 0..self.pick(MAX_METHODS + 1) {
            if !self.spend(1) {
                break;
            }
            self.w.line();
            self.function(Some(&ty), Takes::Nothing);
        }
        // Every other struct also has a method that takes `mut self`. The parity of `id` decides,
        // so no draw moves for it.
        if id.is_multiple_of(2) {
            self.w.line();
            self.mut_self_method(&ty);
        }
        if id % 3 == 1 {
            self.w.line();
            self.w.text("fn to_string(self) -> string { \"s\" }");
        }
        let written_eq = id % 5 == 3;
        if written_eq {
            self.w.line();
            self.w.text("fn eq(self, _other: Self) -> bool { true }");
        }
        self.w.close();
        let body = self.w.swap(header);
        let mut listed = Vec::new();
        if id.is_multiple_of(3) {
            listed.push("Display");
        }
        if written_eq || id.is_multiple_of(2) {
            listed.push("Eq");
        }
        let listed = if listed.is_empty() {
            String::new()
        } else {
            format!(": {}", listed.join(", "))
        };
        self.w.text(&format!("struct S{id}{listed} "));
        self.w.paste(&body);
        self.w.line();
    }

    /// `struct A { b: B ... }` and `struct B { a: A? ... }`, which hold each other, so one field is
    /// a box. The box holds no more than an `A` whose own box is `None`, so every value ends; `B`
    /// is the type of an earlier-declared kind: its other fields are types declared before the
    /// pair.
    fn struct_pair(&mut self) {
        let (a, b) = (self.scope.structs.len(), self.scope.structs.len() + 1);
        let other = |g: &mut Self, size: &mut u64| {
            let mut fields = Vec::new();
            for _ in 0..g.pick(MAX_FIELDS) {
                let mut ty = g.field_type(*size);
                let mut cap = g.size_for(&ty, &CAPS);
                if *size + cap > MOST {
                    (ty, cap) = (Ty::Int(IntType::I64), 0);
                }
                *size += cap;
                let name = g.scope.fresh("g");
                fields.push(Field { name, ty, cap });
            }
            fields
        };
        let mut size_b = 1;
        let mut fields_b = other(self, &mut size_b);
        let mut size_a = 1 + size_b;
        let name = self.scope.fresh("g");
        let mut fields_a = vec![Field {
            name,
            ty: Ty::structure(b, size_b),
            cap: size_b,
        }];
        let rest = other(self, &mut size_a);
        fields_a.extend(rest);
        // The box holds one `A` whose own box is `None`, which is `size_a` (`Gen::object`). Then
        // a `B` is its own fields and that `A`, and an `A` is its fields and that `B`.
        let boxed = size_a;
        let filled = 2 * boxed <= MOST;
        let cap = if filled { boxed } else { 0 };
        if filled {
            size_b += boxed;
            fields_a[0].ty = Ty::structure(b, size_b);
            fields_a[0].cap = size_b;
            size_a = 2 * boxed;
        }
        let name = self.scope.fresh("g");
        let link = fields_b.len();
        fields_b.push(Field {
            name,
            ty: Ty::Optional(Box::new(Ty::structure(a, size_a))),
            cap,
        });
        for (id, fields, size) in [(a, fields_a, size_a), (b, fields_b, size_b)] {
            self.w.text(&format!("struct S{id} "));
            self.w.open();
            for field in &fields {
                self.w.line();
                let written = self.spell(&field.ty);
                self.w.text(&format!("{}: {written}", field.name));
            }
            self.w.close();
            self.w.line();
            self.scope.note_struct(&format!("S{id}"), &fields);
            let cycle = Cycle {
                partner: a + b - id,
                link: (id == b).then_some(link),
            };
            self.scope.structs.push(Struct {
                fields,
                size,
                applied: None,
                inferable: false,
                cycle: Some(cycle),
            });
            self.scope.types.push(Ty::structure(id, size));
        }
    }

    /// `enum E { V ... fn m(self, _other: Self) -> bool { true } }`: variants with no payload,
    /// with fields, or with labeled fields. The first holds only types declared before; a later
    /// one may hold the enum itself, which a value built finite ends in the first. Every other
    /// enum also has a method that takes `mut self`.
    pub(crate) fn enumeration(&mut self) {
        let id = self.scope.enums.len();
        // The body goes into a piece, so the header can name what the compiler writes for it.
        let header = self.w.swap(Piece::default());
        self.w.open();
        let mut variants: Vec<Variant> = Vec::new();
        let mut least = 1;
        // Two variants at least: a pattern of one is refutable, as `while let` needs (E0131).
        for v in 0..2 + self.pick(MAX_VARIANTS - 1) {
            let mut fields = Vec::new();
            let mut size = 1;
            for _ in 0..self.pick(MAX_FIELDS + 1) {
                // Each later variant holds the enum itself as often as not.
                let ty = if v > 0 && fields.is_empty() && self.pick(2) == 0 {
                    Ty::enumeration(id, least)
                } else {
                    self.field_type(size)
                };
                size += ty.floor();
                fields.push(ty);
            }
            if v == 0 {
                least = size;
            }
            let labels: Vec<String> = if !fields.is_empty() && self.pick(3) == 0 {
                fields.iter().map(|_| self.scope.fresh("g")).collect()
            } else {
                Vec::new()
            };
            let name = self.scope.fresh("V");
            let types: Vec<String> = fields.iter().map(ToString::to_string).collect();
            self.w.line();
            self.w.text(&format!("{name}{}", payload(&labels, &types)));
            let variant = Variant {
                name,
                recursive: fields
                    .iter()
                    .any(|f| matches!(f, Ty::Enum { id: own, .. } if *own == id)),
                fields,
                labels,
                inferable: false,
            };
            self.scope.note(&variant);
            variants.push(variant);
        }
        // A method that takes the enum itself, written as `Self` in every other enum. It makes no
        // pick, so that it moves no choice of the items after it, and nothing calls it.
        let own = Ty::enumeration(id, least);
        let other = if id.is_multiple_of(2) {
            "Self".to_string()
        } else {
            self.spell(&own)
        };
        let name = self.scope.fresh("m");
        self.w.line();
        self.w.text(&format!(
            "fn {name}(self, _other: {other}) -> bool {{ true }}"
        ));
        self.scope.enums.push(Enum {
            variants,
            least,
            applied: None,
        });
        self.scope.types.push(Ty::enumeration(id, least));
        // Every other enum also has a method that takes `mut self`. The parity of `id` decides,
        // so no draw moves for it.
        if id.is_multiple_of(2) {
            self.w.line();
            self.mut_self_method(&Ty::enumeration(id, least));
        }
        self.w.close();
        let body = self.w.swap(header);
        // Even enums list `Eq`. Odd enums list `Error`, and `Display` too when `id % 3 == 1`.
        // Neither takes a byte.
        let listed = match (id.is_multiple_of(2), id % 3) {
            (true, _) => ": Eq",
            (false, 1) => ": Display, Error",
            (false, _) => ": Error",
        };
        self.w.text(&format!("enum E{id}{listed} "));
        self.w.paste(&body);
        self.w.line();
    }

    /// `const c[: T] = e`, where `e` folds without a panic (`check/constant.rs`).
    fn constant(&mut self) {
        let ty = self.value_type();
        let name = self.scope.fresh("c");
        self.w.text(&format!("const {name}"));
        if matches!(ty, Ty::Int(int) if int != IntType::I64)
            || matches!(ty, Ty::Float(FloatType::F32))
            || self.pick(2) == 1
        {
            self.w.text(&format!(": {ty}"));
        }
        self.w.text(" = ");
        let folded = self.const_expr(&ty, MAX_SIZE);
        self.w.line();
        self.scope.consts.push(Const {
            name,
            ty,
            value: folded.value,
            size: folded.size,
        });
    }

    /// A constant expression of type `ty`, at most `max` chars if a `string`: literals, earlier
    /// constants, operators and the conversions that cannot fail.
    pub(crate) fn const_expr(&mut self, ty: &Ty, max: u64) -> Folded {
        let names: Vec<usize> = (0..self.scope.consts.len())
            .filter(|&c| self.scope.consts[c].ty == *ty && self.scope.consts[c].size <= max)
            .collect();
        let compound = self.nesting < MAX_NESTING && self.spend(1);
        let choices = 1 + usize::from(!names.is_empty()) + if compound { 3 } else { 0 };
        let choice = self.pick(choices);
        self.nesting += 1;
        let folded = match choice {
            0 => self.const_literal(ty, max),
            1 if !names.is_empty() => {
                let pick = self.pick(names.len());
                let c = &self.scope.consts[names[pick]];
                let folded = Folded {
                    value: c.value,
                    size: c.size,
                };
                let name = c.name.clone();
                self.w.text(&name);
                folded
            }
            n => self.const_compound(ty, max, n % 3),
        };
        self.nesting -= 1;
        folded
    }

    fn const_literal(&mut self, ty: &Ty, max: u64) -> Folded {
        let (text, value, size) = match ty {
            Ty::Int(int) => {
                let (text, value) = self.int_literal_for(*int, false);
                (text, value, 0)
            }
            Ty::Char => {
                let (text, c) = CHARS[self.pick(CHARS.len())];
                (text.to_string(), i128::from(u32::from(c)), 0)
            }
            Ty::String => {
                let len = self.upto(max.min(8));
                (format!("\"{}\"", self.string_text(len, 26)), 0, len)
            }
            Ty::Float(_)
            | Ty::Bool
            | Ty::Unit
            | Ty::Array(_)
            | Ty::Optional(_)
            | Ty::Struct { .. }
            | Ty::Enum { .. } => {
                self.literal(ty, max);
                return Folded { value: 0, size: 0 };
            }
        };
        self.w.text(&text);
        Folded { value, size }
    }

    /// One of three compound forms of a constant of type `ty`, chosen by `form`.
    #[expect(
        clippy::too_many_lines,
        reason = "one arm per type and form, so the constant forms read in one place"
    )]
    fn const_compound(&mut self, ty: &Ty, max: u64, form: usize) -> Folded {
        match (ty, form) {
            (Ty::Int(_), 0) => self.const_arithmetic(ty),
            (Ty::Int(int), 1) if int.is_signed() => {
                // `-(e)`, which overflows only on the smallest value of a signed integer.
                let (piece, operand) = self.capture(|g| g.const_expr(ty, 0));
                if let Some(value) = operand.value.checked_neg().filter(|&n| int.contains(n)) {
                    self.w.text("(-(");
                    self.w.paste(&piece);
                    self.w.text("))");
                    Folded { value, size: 0 }
                } else {
                    self.w.paste(&piece);
                    operand
                }
            }
            (Ty::Int(IntType::I64), _) => {
                let u8_ty = Ty::Int(IntType::U8);
                let u8_names = self.scope.consts.iter().any(|c| c.ty == u8_ty);
                self.w.text("i64(");
                let operand = if u8_names && self.pick(2) == 1 {
                    let names: Vec<usize> = (0..self.scope.consts.len())
                        .filter(|&c| self.scope.consts[c].ty == u8_ty)
                        .collect();
                    let pick = self.pick(names.len());
                    let c = &self.scope.consts[names[pick]];
                    let folded = Folded {
                        value: c.value,
                        size: 0,
                    };
                    let name = c.name.clone();
                    self.w.text(&name);
                    folded
                } else {
                    self.const_expr(&Ty::Char, 0)
                };
                self.w.text(")");
                operand
            }
            (Ty::Float(_), 0) => {
                const OPS: &[&str] = &[" + ", " - ", " * ", " / ", " % "];
                self.w.text("(");
                self.const_expr(ty, 0);
                self.one_of(OPS);
                self.const_expr(ty, 0);
                self.w.text(")");
                Folded { value: 0, size: 0 }
            }
            (Ty::Float(_), 1) => {
                self.w.text("(-(");
                self.const_expr(ty, 0);
                self.w.text("))");
                Folded { value: 0, size: 0 }
            }
            (Ty::Float(float), _) => {
                // Keep the argument non-literal so SE-0213 does not reject inexact `i64` literals.
                self.w.text(&format!("{}(0 + ", float.name()));
                self.const_expr(&Ty::Int(IntType::I64), 0);
                self.w.text(")");
                Folded { value: 0, size: 0 }
            }
            (Ty::Bool, 0) if self.pick(2) == 0 => {
                self.w.text("(!(");
                self.const_expr(ty, 0);
                self.w.text("))");
                Folded { value: 0, size: 0 }
            }
            (Ty::Bool, 0) => {
                self.w.text("(");
                self.const_expr(ty, 0);
                self.one_of(&[" && ", " || "]);
                self.const_expr(ty, 0);
                self.w.text(")");
                Folded { value: 0, size: 0 }
            }
            (Ty::Bool, 1) => {
                let operand = self.value_type();
                self.w.text("(");
                if let Ty::Int(int) = operand
                    && int != IntType::I64
                {
                    self.w.text(&format!("({}(0) + ", int.name()));
                    self.const_expr(&operand, MAX_SIZE);
                    self.w.text(")");
                } else {
                    self.const_expr(&operand, MAX_SIZE);
                }
                self.one_of(&[" == ", " != "]);
                self.const_expr(&operand, MAX_SIZE);
                self.w.text(")");
                Folded { value: 0, size: 0 }
            }
            (Ty::Bool, _) => {
                const ORDERED: &[Ty] = &[
                    Ty::Int(IntType::I8),
                    Ty::Int(IntType::I16),
                    Ty::Int(IntType::I32),
                    Ty::Int(IntType::I64),
                    Ty::Int(IntType::U8),
                    Ty::Int(IntType::U16),
                    Ty::Int(IntType::U32),
                    Ty::Int(IntType::U64),
                    Ty::Float(FloatType::F32),
                    Ty::Float(FloatType::F64),
                    Ty::Char,
                    Ty::String,
                ];
                let operand = ORDERED[self.pick(ORDERED.len())].clone();
                let ops = if self.pick(2) == 0 {
                    [" < ", " <= "]
                } else {
                    [" > ", " >= "]
                };
                self.w.text("(");
                if let Ty::Int(int) = operand
                    && int != IntType::I64
                {
                    self.w.text(&format!("({}(0) + ", int.name()));
                    self.const_expr(&operand, MAX_SIZE);
                    self.w.text(")");
                } else {
                    self.const_expr(&operand, MAX_SIZE);
                }
                for _ in 0..=self.pick(2) {
                    self.one_of(&ops);
                    self.const_expr(&operand, MAX_SIZE);
                }
                self.w.text(")");
                Folded { value: 0, size: 0 }
            }
            (Ty::String, _) => {
                self.w.text("(");
                let lhs = self.const_expr(ty, max);
                self.w.text(" + ");
                let rhs = self.const_expr(ty, max - lhs.size);
                self.w.text(")");
                Folded {
                    value: 0,
                    size: lhs.size + rhs.size,
                }
            }
            // A `char` constant has no compound form.
            (
                Ty::Int(_)
                | Ty::Char
                | Ty::Unit
                | Ty::Array(_)
                | Ty::Optional(_)
                | Ty::Struct { .. }
                | Ty::Enum { .. },
                _,
            ) => self.const_literal(ty, max),
        }
    }

    /// `(a op b)` of integers, with an operator under which it neither overflows its type nor
    /// divides by zero; `+` or `/` always holds one.
    fn const_arithmetic(&mut self, ty: &Ty) -> Folded {
        let Ty::Int(int) = *ty else {
            unreachable!("const_arithmetic expects an integer type");
        };
        let (lhs_piece, lhs) = self.capture(|g| g.const_expr(ty, 0));
        let (rhs_piece, rhs) = self.capture(|g| g.const_expr(ty, 0));
        let (l, r) = (lhs.value, rhs.value);
        let div_overflow = l == int.min() && r == -1;
        let results = [
            (" + ", l.checked_add(r)),
            (" - ", l.checked_sub(r)),
            (" * ", l.checked_mul(r)),
            (" / ", if div_overflow { None } else { l.checked_div(r) }),
            (" % ", if div_overflow { None } else { l.checked_rem(r) }),
        ];
        let valid: Vec<(&str, i128)> = results
            .iter()
            .filter_map(|(op, n)| n.filter(|&v| int.contains(v)).map(|n| (*op, n)))
            .collect();
        let (op, value) = valid[self.pick(valid.len())];
        self.w.text("(");
        self.w.paste(&lhs_piece);
        self.w.text(op);
        self.w.paste(&rhs_piece);
        self.w.text(")");
        Folded { value, size: 0 }
    }

    /// Runs `write`, and returns what it wrote instead of writing it.
    fn capture<T>(&mut self, write: impl FnOnce(&mut Self) -> T) -> (Piece, T) {
        let outer = self.w.swap(Piece::default());
        let result = write(self);
        (self.w.swap(outer), result)
    }
}

/// A payload as written, `(a, b)` or `(l: a, m: b)`, of `values` and their `labels`, if any;
/// nothing for none.
pub(crate) fn payload(labels: &[String], values: &[String]) -> String {
    if values.is_empty() {
        return String::new();
    }
    let parts: Vec<String> = if labels.is_empty() {
        values.to_vec()
    } else {
        labels
            .iter()
            .zip(values)
            .map(|(label, value)| format!("{label}: {value}"))
            .collect()
    };
    format!("({})", parts.join(", "))
}

/// The size of the smallest value of `ty` that a plain write may store (see `size_for`): the floor
/// of the type, or of the payload of an optional, which holds `None` at no size.
fn least_size(ty: &Ty) -> u64 {
    match ty {
        Ty::Optional(payload) => payload.floor(),
        _ => ty.floor(),
    }
}

/// A parameter: in scope, never assigned.
fn param(name: String, ty: Ty, size: u64) -> Var {
    Var::new(name, ty, false, size, 0, 0)
}

/// A `mut` parameter: a variable that the body may assign. It holds at most `size`, the most that
/// a caller's place holds, and what the body adds (`adds`). It stores back a plain write of at
/// most the smallest value of its type, which fits every place of that type. An array has the
/// length and the growth, and a `string` the room, that `adds` gives.
fn mut_param(name: String, ty: Ty, size: u64, adds: Adds) -> Var {
    let base = match &ty {
        Ty::Array(element) => element.floor(),
        _ => least_size(&ty),
    };
    let mut var = Var::new(name, ty, true, base, adds.room, 0);
    // An element reaches that size too, as in a plain parameter.
    var.size = size + adds.room + adds.grow;
    var.elem = var.size;
    var.grow = adds.grow;
    var.len = adds.len;
    var
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use super::*;
    use crate::generate::coverage::{SEEDS, search_seeds, seed};

    /// GIVEN a `mut` parameter of `[i64]` that a caller's place holds at most 100 of
    /// WHEN the parameter is a variable of the body
    /// THEN an element of it can reach that size, as an element of a plain parameter can
    #[test]
    fn a_mut_array_parameter_should_hold_elements_of_the_size_it_takes() {
        let ty = Ty::Array(Box::new(Ty::Int(IntType::I64)));
        let var = mut_param("v1".to_string(), ty.clone(), 100, Adds::default());
        let plain = param("v1".to_string(), ty, 100);
        assert_eq!((var.size, var.elem), (100, plain.elem));
    }

    /// GIVEN a `mut` parameter of `string` that takes 100, adds 16 of room and 64 of growth
    /// WHEN the parameter is a variable of the body
    /// THEN it holds the sum of the three, and so does an element of it
    #[test]
    fn a_mut_parameter_should_hold_what_it_takes_and_what_it_adds() {
        let adds = Adds {
            room: 16,
            grow: 64,
            ..Adds::default()
        };
        let var = mut_param("v1".to_string(), Ty::String, 100, adds);
        assert_eq!((var.size, var.elem), (180, 180));
    }

    /// GIVEN a class, an enum, an optional of each, and types with no size
    /// WHEN a plain write stores the smallest value of the type
    /// THEN its size is that of the class object or of the first variant, and 0 for the rest
    #[test]
    fn least_size_should_give_the_size_of_the_smallest_value() {
        let structure = Ty::structure(0, 9);
        let enumeration = Ty::Enum {
            id: 0,
            least: 5,
            applied: None,
        };
        let optional = |ty: &Ty| Ty::Optional(Box::new(ty.clone()));
        let rows = [
            (structure.clone(), 9),
            (optional(&structure), 9),
            (enumeration.clone(), 5),
            (optional(&enumeration), 5),
            (Ty::String, 0),
            (Ty::Array(Box::new(structure.clone())), 0),
            (optional(&Ty::String), 0),
            (optional(&optional(&structure)), 0),
            (Ty::Int(IntType::I64), 0),
            (optional(&Ty::Int(IntType::I64)), 0),
        ];
        for (ty, size) in rows {
            assert_eq!(least_size(&ty), size, "{ty}");
        }
    }

    #[test]
    fn a_draw_should_give_an_interface_the_associated_type_of_its_part() {
        for draw in 0..18 {
            let expected = match draw {
                0..=8 => None,
                9..=11 => Some((false, "i64")),
                12..=14 => Some((false, "string")),
                _ => Some((true, "string")),
            };
            let drawn = Assoc::drawn(7, draw).map(|a| {
                assert_eq!(a.name, "A7");
                (a.bounded, a.plain)
            });
            assert_eq!(drawn, expected, "draw {draw}");
        }
    }

    #[test]
    fn a_pick_of_zero_should_leave_a_requirement_without_a_result() {
        assert_eq!([0, 1, 2].map(has_result), [false, true, true],);
    }

    #[test]
    fn a_draw_of_zero_should_come_up_heads() {
        assert_eq!([0, 1].map(heads), [true, false]);
    }

    /// An empty input draws zero everywhere, so `main` calls the function of the conformances,
    /// and the program writes that function.
    #[test]
    fn an_empty_input_should_call_the_function_of_the_conformances() {
        let source = crate::generate::generate(&[]).plain;
        assert!(source.contains("    shapes()\n"), "{source}");
        assert!(source.contains("fn shapes() {"), "{source}");
    }

    /// `later<k>` takes the bounded parameter bare, then in a form for each level of the fix for
    /// #283. Each parameter has its own argument, in the same place, and the call has the site
    /// first. The helpers it calls are declared once, and the draws put `T` and `U` in `Two` in
    /// both orders.
    #[test]
    fn a_program_with_interfaces_should_call_later_with_the_forms_that_name_t() {
        let mut found = false;
        let mut pairs = std::collections::BTreeSet::new();
        // What no seed has yet: the search stops when it is empty, and the assertion prints it.
        let absent = |found: bool, pairs: &std::collections::BTreeSet<&str>| -> Vec<String> {
            let mut absent = Vec::new();
            if !found {
                absent.push("no seed declares `later0`".to_string());
            }
            if pairs.len() != 2 {
                absent.push(format!(
                    "{} of the 2 pairs of `Two`: {pairs:?}",
                    pairs.len()
                ));
            }
            absent
        };
        search_seeds(SEEDS, |n| {
            let g = crate::generate::generate(&seed(n));
            for pair in ["Two<[T], [U]>", "Two<[U], [T]>"] {
                if g.program.contains(&format!("_h: {pair}")) {
                    pairs.insert(pair);
                }
            }
            if !g.program.contains("fn later0<") {
                return absent(found, &pairs).is_empty();
            }
            found = true;
            for part in [
                "fn same<X>(x: X) -> X { x }",
                "fn none_of<X>() -> X? { None }",
                "struct Two<A, B> {",
                "fn pair<X>() -> Two<X, X> { Two(_a: None, _b: None) }",
            ] {
                assert_eq!(
                    g.program.matches(part).count(),
                    1,
                    "{part} in {}",
                    g.program
                );
            }
            // The site is the first argument of the call.
            let call = "    let _ = later0(";
            let site = g
                .bound_sites
                .iter()
                .find(|site| g.program[..site.at.start].ends_with(call))
                .unwrap_or_else(|| panic!("a bound site in the call of `later0` in {}", g.program));
            let value = &g.program[site.at.clone()];
            let args: Vec<&str> = g.program[site.at.end..]
                .lines()
                .next()
                .and_then(|line| line.strip_prefix(", "))
                .and_then(|line| line.strip_suffix(')'))
                .unwrap_or_else(|| panic!("the arguments of `later0` in {}", g.program))
                .split(", ")
                .collect();
            let params: Vec<&str> = g
                .program
                .lines()
                .find_map(|line| line.strip_prefix("fn later0<"))
                .and_then(|line| line.split_once("(_a: T, _"))
                .and_then(|(_, line)| line.split_once(") -> i64"))
                .unwrap_or_else(|| panic!("the parameters of `later0` in {}", g.program))
                .0
                .split(", _")
                .collect();
            assert_eq!(args.len(), 7, "{args:?}");
            assert_eq!(params.len(), 7, "{params:?}");
            for (param, arg) in params.iter().zip(&args) {
                let want = match param.as_bytes()[0] {
                    b'b' => format!("[same({value})]"),
                    b'c' => "none_of()".to_string(),
                    b'd' => format!("H0(v: {value})"),
                    b'e' => "[none_of()]".to_string(),
                    b'f' => "same(none_of())".to_string(),
                    b'g' => "same([none_of()])".to_string(),
                    b'h' => "pair()".to_string(),
                    _ => panic!("the parameter {param} in {}", g.program),
                };
                assert_eq!(*arg, want, "the argument of {param} in {}", g.program);
            }
            absent(found, &pairs).is_empty()
        });
        let absent = absent(found, &pairs);
        assert!(absent.is_empty(), "{absent:#?}");
    }

    /// The draws that order the seven parameters after `_a` of `later<k>` reach many orders (the
    /// seeds hold 64 of the 5040), so a draw that reaches fewer than 16 fails.
    #[test]
    fn later_should_take_its_parameters_in_many_orders() {
        let mut orders = std::collections::BTreeSet::new();
        for data in crate::generate::coverage::seeds() {
            for line in crate::generate::generate(&data).program.lines() {
                if let Some((_, params)) = line
                    .strip_prefix("fn later")
                    .and_then(|rest| rest.split_once("(_a: T, _"))
                    && let Some((params, _)) = params.split_once(") -> i64")
                {
                    let names: Vec<&str> = params.split(", _").map(|p| &p[..1]).collect();
                    assert_eq!(names.len(), 7, "{line}");
                    orders.insert(names.join(" "));
                }
            }
        }
        assert!(
            orders.len() >= 16,
            "only {} orders: {orders:?}",
            orders.len()
        );
    }

    /// Every row of the table of replacements has a site in the programs of the seeds, and a
    /// site is the argument alone: what comes before it opens the argument list or names the
    /// field, and what comes after it ends the argument.
    #[test]
    fn the_seeds_should_hold_a_bound_site_for_each_replacement() {
        let mut rows = std::collections::BTreeSet::new();
        let expected = [
            ("Display & Eq", NO_BOUND),
            ("Eq", NO_BOUND),
            ("Ord", NO_BOUND),
            ("Pinned", "true"),
            ("generic interface", NO_BOUND),
            ("interface", NO_BOUND),
            ("two interfaces", NO_BOUND),
        ]
        .map(|(row, broken)| (row.to_string(), broken));
        search_seeds(SEEDS, |n| {
            let g = crate::generate::generate(&seed(n));
            for site in &g.bound_sites {
                let (before, after) = (&g.program[..site.at.start], &g.program[site.at.end..]);
                assert!(before.ends_with('(') || before.ends_with("v: "), "{before}");
                assert!(after.starts_with(')') || after.starts_with(','), "{after}");
                let row = match site.bound.as_str() {
                    "Display" => panic!("every type conforms to `Display`: it has no site"),
                    bound @ ("Eq" | "Ord" | "Pinned" | "Display & Eq") => bound,
                    bound if bound.contains(" & ") => "two interfaces",
                    bound if bound.contains('<') => "generic interface",
                    _ => "interface",
                };
                rows.insert((row.to_string(), site.broken));
            }
            expected.iter().all(|row| rows.contains(row))
        });
        let unexpected: Vec<_> = rows.iter().filter(|row| !expected.contains(row)).collect();
        assert!(
            unexpected.is_empty(),
            "rows not in the table: {unexpected:?}"
        );
        let missing: Vec<_> = expected.iter().filter(|row| !rows.contains(row)).collect();
        assert!(missing.is_empty(), "rows with no site: {missing:?}");
    }
}
