//! The statement rules. Each statement starts a line, spends fuel, and counts toward the cost of
//! the body it is in (decision 5).

use super::expr::{Info, array_size};
use super::mistake::Kind;
use super::scope::{Field, Ty, Var};
use super::writer::{Rewrite, Site, allowed};
use super::{Gen, MAX_BOUND, MAX_LOOPS, MAX_SIZE};
use crate::number::{IntType, NumberType};

/// What each `break` of a `loop` value gives: a value of `ty` of at most `max`, written with
/// `synth` (`Gen::expr`).
struct Value {
    ty: Ty,
    max: u64,
    synth: bool,
}

/// A loop whose body holds the point being written, which a `break` or `continue` there may
/// leave.
struct Target {
    /// Its loop label, if it has one.
    label: Option<String>,
    /// Whether a jump names the label, so it is used (W0008).
    used: bool,
    /// For a `loop` value, what its `break`s give.
    value: Option<Value>,
    /// The most size a `break` gave.
    size: u64,
}

/// What a statement may do to a `mut` parameter: write an element, `push`, or `+=` on a `string`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum MutUse {
    Element,
    Push,
    Append,
}

/// A field of a struct that a statement or a `mut` argument writes: the local `root`, or its
/// element `at` if `element`, then the fields of `steps`, each as the struct's id and the field's
/// index in it. The last step is the field itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct StructPath {
    pub(crate) root: usize,
    pub(crate) element: bool,
    pub(crate) at: u64,
    pub(crate) steps: Vec<(usize, usize)>,
}

impl StructPath {
    /// The field that the path ends at.
    pub(crate) fn field<'s>(&self, scope: &'s super::scope::Scope) -> &'s Field {
        let &(id, f) = self.steps.last().expect("a path should hold a step");
        &scope.structs[id].fields[f]
    }
}

/// The most struct levels a write path nests.
const MAX_DEPTH: usize = 3;

/// The most statements in a block, before its jump.
const MAX_STATEMENTS: usize = 8;
/// The most blocks nest, statements' and values' alike.
pub(crate) const MAX_BLOCKS: u32 = 4;
/// A statement of `main` is followed by a `mut` call where a draw of its own gives 0 out of this
/// many, and one can be written.
const MUT_CALL_ONE_IN: usize = 3;
/// The fuel of a `mut` call, and of each `mut` function: it takes none of the program's.
pub(crate) const MUT_FUEL: u64 = 40;

/// The jumps a statement may make at the point being written.
#[derive(Default)]
pub(crate) struct Jumps {
    /// `return`: in a statement block of a function or `main`, outside every value block.
    pub(crate) ret: bool,
    /// `break` and `continue`: the loops whose body holds the point, innermost last, outside
    /// every value block in them.
    loops: Vec<Target>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OpenUse {
    Required,
    If,
    Match,
    Array,
    Break,
    Coalesce,
    Binary,
    GenericCall,
    DependentIf,
    WriteAssign,
    WriteElement,
    WritePush,
    WriteField,
    MatchLiteral,
    MatchVariant,
    OrPattern,
    MutArg,
    ReceiverLen,
    ReceiverContains,
    ToAny,
}

#[derive(Clone, Copy)]
enum Rule {
    Print,
    Let,
    OpenLet,
    Discard,
    Inexact,
    Assign,
    /// `v[i] = e`.
    Element,
    /// `v.push(e)`, `v[i].push(e)`, `v[i]?.push(e)`, `v?.push(e)`, or a guarded push onto a `mut`
    /// field.
    Push,
    /// `v.g = e` or `v?.g = e`, or `op=` in place of `=` for a number.
    SetField,
    /// A write to a field of a struct local at any depth: `v.a.g = e`, `v[i].g = e`, or a guarded
    /// `push` or element write onto an array field.
    SetStruct,
    Compound,
    If,
    While,
    WhileLet,
    /// `let p = e else { ... }`.
    LetElse,
    Loop,
    For,
    ForArray,
    Call,
    /// A call that passes places to `mut` parameters, or `exchange` of a place.
    MutCall,
}

impl Gen<'_> {
    /// The statements of a block, each on a line of its own; then, if `jump`, now and then a
    /// jump, which ends the block so no code after it is unreachable (W0001).
    pub(crate) fn stmts(&mut self, jump: bool) {
        let mut count = 0;
        while count < MAX_STATEMENTS && self.pick(8) != 0 && self.spend(1) {
            self.stmt();
            count += 1;
        }
        // A loop label that no jump names yet gets one here, so it is used (W0008).
        let innermost = self.jumps.loops.len().checked_sub(1);
        if jump && let Some(at) = innermost.filter(|&at| self.unused(at)) {
            self.w.line();
            self.cost.statement();
            let kind = ["continue", "break"][self.pick(2)];
            return self.loop_jump(kind, at, true);
        }
        // Where only a panic can jump, as in a value block, a block ends in one only now and then.
        let other = self.jumps.ret || innermost.is_some();
        if jump && self.pick(4) == 3 && (other || self.pick(32) == 31) && self.spend(1) {
            self.w.line();
            if self.blocks < MAX_BLOCKS && self.pick(2) == 1 {
                self.cost.statement();
                self.if_stmt(true);
            } else {
                self.jump();
            }
        }
    }

    /// `main`'s statements. Each takes a share of the fuel left, so the first cannot spend it
    /// all, and half of them call a function or a method.
    pub(crate) fn main_stmts(&mut self) {
        for count in 0..MAX_STATEMENTS {
            if self.pick(32) == 0 || !self.spend(1) {
                break;
            }
            let share = self.fuel / (MAX_STATEMENTS - count) as u64;
            let rest = self.fuel - share;
            self.fuel = share;
            if !self.callees_any().is_empty() && self.pick(2) == 1 {
                self.w.line();
                self.cost.statement();
                self.statement(Self::call_stmt);
            } else {
                self.stmt();
            }
            self.fuel += rest;
            self.mut_statement();
        }
    }

    /// Now and then, a `mut` call after a statement of `main`, from the spare streams and with
    /// fuel of its own: the statements of `main` that follow are the same with or without it.
    pub(super) fn mut_statement(&mut self) {
        if self.mut_pick(MUT_CALL_ONE_IN) != 0 || !self.mut_call_possible() {
            return;
        }
        let fuel = std::mem::replace(&mut self.fuel, MUT_FUEL);
        self.swap_streams();
        self.w.line();
        self.cost.statement();
        self.statement(Self::mut_call);
        self.swap_streams();
        self.fuel = fuel;
    }

    /// A call of a function or a method as a statement, printing what it returns where it can.
    fn call_stmt(&mut self) {
        let callees = self.callees_any();
        let callee = callees[self.pick(callees.len())];
        let ret = &self.scope.funcs[callee].ret;
        // Every type prints but `unit`; an optional warns (W0015), then prints.
        let print = *ret != Ty::Unit;
        if print {
            self.w.text("print(");
        }
        self.invoke(callee, false);
        if print {
            self.w.text(")");
        }
    }

    pub(crate) fn stmt(&mut self) {
        let mut rules = vec![Rule::Print, Rule::Let, Rule::Discard, Rule::Inexact];
        if self.scope.vars.iter().any(assignable) {
            rules.push(Rule::Assign);
        }
        if self.scope.vars.iter().any(|var| self.settable(var)) {
            rules.push(Rule::Element);
        }
        if !self.push_targets().is_empty() {
            rules.push(Rule::Push);
        }
        if !self.field_targets().is_empty() {
            // Twice: a `mut` field is rare in scope, and it takes both `=` and `op=`.
            rules.extend([Rule::SetField, Rule::SetField]);
        }
        if !self.compound_targets().is_empty() {
            rules.push(Rule::Compound);
        }
        if !self.struct_paths().is_empty() {
            // Twice, as `SetField` is: a struct local is rare in scope.
            rules.extend([Rule::SetStruct, Rule::SetStruct]);
        }
        if self.blocks < MAX_BLOCKS {
            rules.push(Rule::If);
            // A block that ends in a panic only ends a run, so one needs a jump that leaves.
            if self.ctx.leaves && self.can_jump() {
                rules.extend([Rule::LetElse; 3]);
            }
            if self.cost.depth() < MAX_LOOPS {
                rules.extend([Rule::For, Rule::ForArray]);
                // A `while` is three statements: its counter, itself and the step; a `loop`, four,
                // with its guard.
                if self.fuel >= 2 {
                    rules.extend([Rule::While, Rule::WhileLet, Rule::Loop]);
                }
            }
        }
        if !self.callees_any().is_empty() {
            rules.push(Rule::Call);
        }
        // Only in a `mut` function, whose streams are its own.
        if self.ctx.mut_fn && self.pick(4) == 0 && self.mut_call_possible() {
            rules.push(Rule::MutCall);
        }
        if self.fuel >= 1 {
            rules.push(Rule::OpenLet);
        }
        self.w.line();
        self.cost.statement();
        self.statement(|g| {
            let rule = rules[g.pick(rules.len())];
            g.stmt_rule(rule);
        });
    }

    /// Writes a statement by `write`. Before it, the rewritten copy then holds the `let`s its
    /// expressions moved there, and now and then an `if false` with a copy of it (decision 2).
    /// Its expressions run unconditionally and after no effect, as far as the statement goes.
    pub(crate) fn statement(&mut self, write: impl FnOnce(&mut Self)) {
        self.statements += 1;
        let conditional = std::mem::take(&mut self.scope.conditional);
        let effect = std::mem::take(&mut self.ctx.effect);
        let start = self.w.begin();
        let before = self
            .scope
            .func
            .map_or(0, |f| self.scope.funcs[f].inline_calls);
        write(self);
        let added_inline = self.scope.func.is_some_and(|f| {
            self.scope.funcs[f].inline && self.scope.funcs[f].inline_calls > before
        });
        // A statement is never after a block's last expression. An `if false` copy must not add a
        // second `@inline` call inside an `@inline` body (decision 15).
        let dead = allowed(Rewrite::DeadIf, &Site::default())
            && self.rewrite_pick(8) == 7
            && !added_inline;
        self.w.end(start, dead);
        self.scope.conditional = conditional;
        self.ctx.effect = effect;
    }

    /// A `unit` value: half the time a call of a `unit` function, when there is one, and else `{}`.
    fn unit_value(&mut self) {
        if !self.callees(&Ty::Unit, 0).is_empty() && self.pick(2) == 0 {
            self.call(&Ty::Unit, 0);
        } else {
            self.w.text("{}");
        }
    }

    /// `break` after `target`, a loop label or nothing: bare, or with `{}` or `u`, or with `last`.
    fn unit_break(&mut self, target: &str, last: Option<&str>) {
        let value = last.unwrap_or_else(|| ["", " {}", " u"][self.unit_pick(3)]);
        self.w.text(&format!("break{target}{value}"));
    }

    /// `({ let mut c = 1; loop { if c == 0 { break } c -= 1 ... } })`, a `loop` of `unit` that
    /// counts down as `loop_stmt`'s does. Bare `break`s and `break`s of a `unit` value end it, in
    /// any order. Now and then they leave an inner loop through the label of the outer one. A bare
    /// `break` gives a `unit` too. The last `break` gives `last`, if any. It draws from its own
    /// stream and writes no call, so each other choice of the seed stays where it was.
    fn unit_loop(&mut self, last: Option<&str>) {
        let counter = self.scope.fresh("v");
        let cond = ["true", "false"][self.unit_pick(2)];
        let label = (self.unit_pick(2) == 0).then(|| self.scope.fresh("l"));
        let head = label
            .as_ref()
            .map_or(String::new(), |label| format!("{label}: "));
        self.w.text(&format!(
            "({{ let mut {counter} = 1; {head}loop {{ if {counter} == 0 {{ "
        ));
        self.unit_break("", None);
        self.w.text(&format!(" }}; {counter} -= 1; "));
        let target = match &label {
            Some(label) => {
                let inner = self.scope.fresh("v");
                self.w.text(&format!(
                    "let mut {inner} = 1; loop {{ if {inner} == 0 {{ break }}; {inner} -= 1; "
                ));
                format!(" {label}")
            }
            None => String::new(),
        };
        self.w.text(&format!("if {cond} {{ "));
        self.unit_break(&target, None);
        self.w.text(" }; ");
        self.unit_break(&target, last);
        self.w
            .text(if label.is_some() { " } } })" } else { " } })" });
    }

    /// A block that binds a `()`: of `{}`, a block with no tail or a call of a `unit` function.
    /// Now and then it binds the `()` again from a call of a `unit?` function (`optional_units`).
    /// Then it prints, stores or compares it. Now and then a `unit` loop (`unit_loop`) follows
    /// as a statement, binds the `()` again, or stands for an operand.
    fn printed_unit(&mut self) {
        let tails = [
            "[u, u]",
            "[u, u] == [u]",
            "[u] != [u]",
            "Some(u) == Some(u)",
            "u < u",
            "u >= u",
        ];
        let tail = tails[self.pick(tails.len())];
        self.w.text("{ let u = ");
        self.unit_value();
        self.w.text("; ");
        if self.unit_pick(4) == 0 {
            let name = format!("uq{}", self.optional_units);
            self.optional_units += 1;
            self.w.text(&format!("let u = {name}(u) ?? u; "));
        }
        match self.unit_pick(4) {
            0 => self.w.text(tail),
            1 => {
                self.unit_loop(None);
                self.w.text(&format!("; {tail}"));
            }
            2 => {
                self.w.text("let u = ");
                self.unit_loop(Some(" u"));
                self.w.text(&format!("; {tail}"));
            }
            _ => {
                // A `$` is the loop.
                let operands = ["[$, u]", "Some($) == Some(u)", "$ < u"];
                let (before, after) = operands[self.unit_pick(operands.len())]
                    .split_once('$')
                    .expect("each operand form should hold a `$`");
                self.w.text(before);
                self.unit_loop(None);
                self.w.text(after);
            }
        }
        self.w.text(" }");
    }

    /// `fn uq<n>(u: unit) -> unit? { .. }` for each call that `printed_unit` wrote. The body ends
    /// in a `unit` value: `u`, or an `if` or a `match` whose branches are each `u`. The function
    /// gives it as `Some(())`. The functions come after `main` and draw only from `nu`, so no
    /// other choice moves.
    pub(crate) fn optional_units(&mut self) {
        let helpers = std::mem::take(&mut self.ctx.open_helpers);
        self.w.paste(&helpers);
        let bodies = [
            "u",
            "if true { u } else { u }",
            "match 0 { 0 => u; _ => u }",
        ];
        for n in 0..self.optional_units {
            let body = bodies[self.unit_pick(bodies.len())];
            self.w
                .text(&format!("fn uq{n}(u: unit) -> unit? {{ {body} }}"));
            self.w.line();
        }
    }

    /// A value for `print`, in a `form` from 0 to 4: as it is, interpolated alone, interpolated
    /// with a width, through `to_string`, or a value from a `unit`. Each of the first four
    /// writes the same text for any type. An optional in the first three forms warns (W0015),
    /// and `to_string` of it does not.
    fn printed_value(&mut self, form: usize) {
        if form == 4 {
            self.printed_unit();
            return;
        }
        if form == 3 {
            let ty = self.bare_type();
            self.w.text("(");
            self.ctx.synth = true;
            self.expr(&ty, MAX_SIZE);
            self.w.text(").to_string()");
            return;
        }
        let ty = self.bare_type();
        if form == 0 {
            self.ctx.synth = true;
            self.expr(&ty, MAX_SIZE);
            return;
        }
        let one_line = std::mem::replace(&mut self.ctx.one_line, true);
        self.w.text("\"{");
        self.ctx.synth = true;
        self.expr(&ty, MAX_SIZE);
        if form == 2 {
            let align = ["", "<", ">", "^"][self.pick(4)];
            let width = self.upto(39) + 1;
            self.w.text(&format!(":{align}{width}"));
        }
        self.w.text("}\"");
        self.ctx.one_line = one_line;
    }

    fn stmt_rule(&mut self, rule: Rule) {
        match rule {
            Rule::Print => {
                // One pick for both, so that the bytes after it stay where they were: the stream
                // is `print` or `eprint`, and the form is the value's.
                let choice = self.pick(10);
                self.w.text(["print(", "eprint("][choice % 2]);
                self.printed_value(choice / 2);
                self.w.text(")");
            }
            Rule::Let => self.let_stmt(),
            Rule::OpenLet => self.open_let(),
            Rule::Discard => {
                self.w.text("let _ = ");
                let ty = self.bare_type();
                self.ctx.synth = true;
                self.expr(&ty, MAX_SIZE);
            }
            Rule::Inexact => {
                self.w.text("let _ = ");
                if self.pick(2) == 0 {
                    self.inexact();
                } else {
                    const CLASSIFY: &[&str] = &["is_nan", "is_finite", "is_infinite"];
                    self.w.text("(");
                    self.inexact();
                    self.w.text(").");
                    self.one_of(CLASSIFY);
                    self.w.text("()");
                }
            }
            Rule::Assign => {
                let vars: Vec<usize> = (0..self.scope.vars.len())
                    .filter(|&v| assignable(&self.scope.vars[v]))
                    .collect();
                let pick = self.pick(vars.len());
                let var = &self.scope.vars[vars[pick]];
                let (ty, base) = (var.ty.clone(), var.base);
                self.w.text(&format!("{} = ", var.name));
                self.expr(&ty, base);
            }
            Rule::Element => {
                let vars: Vec<usize> = (0..self.scope.vars.len())
                    .filter(|&v| self.settable(&self.scope.vars[v]))
                    .collect();
                let pick = self.pick(vars.len());
                self.set_element(vars[pick]);
            }
            Rule::SetField => self.set_field(),
            Rule::SetStruct => self.set_struct_field(),
            Rule::Push => self.push_stmt(),
            Rule::Compound => self.compound(),
            Rule::If => self.if_stmt(false),
            Rule::While => self.while_stmt(),
            Rule::WhileLet => self.while_let(),
            Rule::LetElse => self.let_else(),
            Rule::Loop => {
                self.loop_stmt(None);
            }
            Rule::For => self.for_stmt(),
            Rule::ForArray => self.for_array(),
            Rule::Call => self.call_stmt(),
            Rule::MutCall => self.mut_call(),
        }
    }

    /// `v[i] = e` of the local `v`, whose type is an array that `settable` says takes it.
    fn set_element(&mut self, v: usize) {
        let var = &self.scope.vars[v];
        let (name, len, base) = (var.name.clone(), var.len, var.base);
        let Ty::Array(element) = var.ty.clone() else {
            unreachable!("only an array has elements")
        };
        let at = self.upto(len - 1);
        self.w.text(&format!("{name}[{at}] = "));
        self.expr(&element, base);
    }

    /// What a statement may do to the `mut` parameter `v`, which adds what `Adds` says.
    pub(crate) fn mut_uses(&self, v: usize) -> Vec<MutUse> {
        let var = &self.scope.vars[v];
        let mut uses = Vec::new();
        if self.settable(var) {
            uses.push(MutUse::Element);
        }
        if self
            .push_targets()
            .iter()
            .any(|target| matches!(target, Push::Local(w) if *w == v))
        {
            uses.push(MutUse::Push);
        }
        if var.ty == Ty::String && var.room > 0 {
            uses.push(MutUse::Append);
        }
        uses
    }

    /// A statement that does `usage` to the `mut` parameter `v`: the function changes what its
    /// caller's place holds, within what it adds.
    pub(crate) fn mut_use(&mut self, v: usize, usage: MutUse) {
        match usage {
            MutUse::Element => self.set_element(v),
            MutUse::Push => {
                let name = self.scope.vars[v].name.clone();
                let Ty::Array(element) = self.scope.vars[v].ty.clone() else {
                    unreachable!("only an array takes a push")
                };
                self.w.text(&format!("{name}.push("));
                self.pushed(v, &element);
            }
            MutUse::Append => self.compound_at(v, false),
        }
    }

    /// `let [mut] v[: T] = e`. A mutable `string` gets a size for its first value and plain
    /// assignments, and room for what `+=` adds; a mutable optional of a size, a size. Now and
    /// then a mutable `[T]` becomes `[[T]?]`, which `any_type` never gives.
    fn let_stmt(&mut self) {
        let mut ty = self.any_type();
        let mutable = self.pick(2) == 1;
        // The only local whose element takes `?.push`: a third layer that `any_type` never makes.
        // `[[T]]` is too rare a source, so a plain `[T]` gives it.
        if mutable
            && let Ty::Array(element) = &ty
            && !matches!(**element, Ty::Array(_) | Ty::Optional(_))
            && self.pick(8) == 0
        {
            ty = Ty::Array(Box::new(Ty::Optional(Box::new(ty))));
        }
        self.let_typed(ty, mutable);
    }

    /// Declares `let v = <open value>` without a type and settles `v` with either a required-type
    /// use, a join expression, or a stage 2 position form.
    pub(crate) fn open_let(&mut self) {
        self.spend(1);
        let mut ty = match self.pick(4) {
            0 => {
                let payload = if !self.scope.enums.is_empty() && self.pick(2) == 0 {
                    let id = self.pick(self.scope.enums.len());
                    self.scope.enum_ty(id)
                } else {
                    match self.bare_type() {
                        Ty::Optional(inner) => *inner,
                        other => other,
                    }
                };
                Ty::Optional(Box::new(payload))
            }
            1 => Ty::Array(Box::new(self.bare_type())),
            2 => {
                let ints: Vec<IntType> = NumberType::ACTIVE
                    .iter()
                    .filter_map(|num| match num {
                        NumberType::Int(int) if *int != IntType::I64 => Some(*int),
                        NumberType::Int(_) | NumberType::Float(_) => None,
                    })
                    .collect();
                Ty::Int(ints[self.pick(ints.len())])
            }
            _ => Ty::Int(IntType::I64),
        };
        let use_kind = self.pick_open_use(&ty);
        // Prevent `Rewrite::Let` from hoisting the settling use above the open declaration.
        self.ctx.effect = true;
        match use_kind {
            OpenUse::WriteField => {
                self.open_field_write_stmt();
                return;
            }
            OpenUse::OrPattern => {
                if !self.has_open_or_enum() {
                    self.with_open_helpers(Self::declare_open_or_enum);
                }
                self.open_or_match_stmt();
                return;
            }
            OpenUse::ReceiverContains => {
                ty = Ty::Array(Box::new(self.eq_type()));
            }
            _ => {}
        }
        let name = self.scope.local();
        let mutable = matches!(
            use_kind,
            OpenUse::DependentIf
                | OpenUse::WriteAssign
                | OpenUse::WriteElement
                | OpenUse::WritePush
                | OpenUse::MutArg
                | OpenUse::ReceiverContains
        );
        self.w.text(if mutable { "let mut " } else { "let " });
        self.w.text(&format!("{name} = "));
        let init = self.open_let_init(&ty, use_kind);
        self.w.line();
        self.cost.statement();
        if let OpenUse::DependentIf = use_kind {
            self.w.text(&format!(
                "let _ = (if true {{ {name}.push(\"a\"); 1 }} else {{ {name}[0].len() }})"
            ));
            return;
        }
        self.open_let_use(&ty, &name, init, use_kind);
        if !mutable {
            let mut var = Var::new(name, ty, false, init.size, 0, self.cost.depth());
            var.len = init.len;
            if let Ty::Array(_) = var.ty {
                var.elem = init.size - init.len;
            }
            self.scope.vars.push(var);
        }
    }

    fn open_let_init(&mut self, ty: &Ty, use_kind: OpenUse) -> Info {
        match use_kind {
            OpenUse::DependentIf
            | OpenUse::WritePush
            | OpenUse::ReceiverLen
            | OpenUse::ReceiverContains => {
                self.w.text("[]");
                Info::of(&[], 0, true)
            }
            OpenUse::WriteElement => {
                let Ty::Array(element) = ty else {
                    unreachable!("`OpenUse::WriteElement` should only run on arrays")
                };
                let len = 1 + self.upto(MAX_BOUND - 1);
                self.w.text("[");
                let val_info = if matches!(&**element, Ty::Optional(_)) {
                    self.w.text("None");
                    Info::leaf(0)
                } else if let Ty::Int(int) = **element
                    && int.is_signed()
                {
                    let n = self.int(0, 127);
                    self.w.text(&n.to_string());
                    Info::literal(0, Some(i128::from(n)))
                } else {
                    let (text, value) = self.u8_literal();
                    self.w.text(&text);
                    Info::literal(0, Some(value))
                };
                self.w.text(&format!("; {len}]"));
                Info {
                    len,
                    ..Info::of(&[val_info], array_size(len, 0), true)
                }
            }
            OpenUse::WriteAssign => {
                if matches!(ty, Ty::Array(_)) {
                    self.w.text("[]");
                    Info::leaf(0)
                } else {
                    self.open_value(ty, MAX_SIZE)
                        .expect("`open_let` should only pick a type with an open value")
                }
            }
            OpenUse::Binary => {
                if matches!(ty, Ty::Int(_)) {
                    self.open_int_small()
                } else {
                    self.open_value(ty, MAX_SIZE)
                        .expect("`open_let` should only pick a type with an open value")
                }
            }
            _ => self
                .open_value(ty, MAX_SIZE)
                .expect("`open_let` should only pick a type with an open value"),
        }
    }

    fn open_let_use(&mut self, ty: &Ty, name: &str, init: Info, use_kind: OpenUse) {
        let open = || super::OpenLocal {
            name: name.to_string(),
            ty: ty.clone(),
            info: init,
        };
        match use_kind {
            OpenUse::Required => {
                let written = self.spell(ty);
                self.w.text(&format!("let _: {written} = {name}"));
            }
            OpenUse::If => {
                self.w.text("let _ = ");
                self.conditionally(|g| {
                    g.if_expr_open(ty, MAX_SIZE, true, open());
                });
            }
            OpenUse::Match => {
                self.w.text("let _ = ");
                self.conditionally(|g| {
                    g.match_expr_open(ty, MAX_SIZE, true, open());
                });
            }
            OpenUse::Array => {
                self.w.text("let _ = ");
                self.array_literal_open(ty, MAX_SIZE, true, open());
            }
            OpenUse::Break => {
                self.w.text("let _ = ");
                self.loop_value_open(ty, MAX_SIZE, &open());
            }
            OpenUse::Coalesce => {
                let Ty::Optional(payload) = ty else {
                    unreachable!("`OpenUse::Coalesce` should only run on optional open locals")
                };
                self.w.text("let _ = ");
                self.coalesce_open(payload, MAX_SIZE, &open());
            }
            OpenUse::Binary => {
                self.w.text("let _ = ");
                if matches!(ty, Ty::Int(_)) && self.pick(2) == 0 {
                    self.arithmetic_open(ty, &open());
                } else {
                    self.equal_open(open());
                }
            }
            OpenUse::GenericCall => {
                self.w.text("let _ = ");
                self.open_gcall(open());
            }
            OpenUse::WriteAssign => self.open_write_assign(ty, name),
            OpenUse::WriteElement => self.open_write_element(ty, name),
            OpenUse::WritePush => {
                let Ty::Array(element) = ty else {
                    unreachable!("`OpenUse::WritePush` should only run on arrays")
                };
                self.w.text(&format!("{name}.push("));
                self.ctx.synth = true;
                self.expr(element, MAX_SIZE);
                self.w.text(")");
            }
            OpenUse::MatchLiteral => self.open_match_pattern(ty, name, false),
            OpenUse::MatchVariant => self.open_match_pattern(ty, name, true),
            OpenUse::MutArg => self.open_mut_arg(ty, name),
            OpenUse::ReceiverLen => {
                self.w.text(&format!("let _ = {name}.len()"));
                self.w.line();
                self.cost.statement();
                let written = self.spell(ty);
                self.w.text(&format!("let _: {written} = {name}"));
            }
            OpenUse::ReceiverContains => {
                let Ty::Array(element) = ty else {
                    unreachable!("`OpenUse::ReceiverContains` should only run on arrays")
                };
                self.w.text(&format!("let _ = {name}.contains("));
                self.ctx.synth = true;
                self.expr(element, MAX_SIZE);
                self.w.text(")");
                self.w.line();
                self.cost.statement();
                self.w.text(&format!("{name}.push("));
                self.ctx.synth = true;
                self.expr(element, MAX_SIZE);
                self.w.text(")");
            }
            OpenUse::ToAny => {
                self.w.text(&format!("let _: any Display = {name}"));
            }
            OpenUse::DependentIf | OpenUse::WriteField | OpenUse::OrPattern => {
                unreachable!("statement-level open uses should be handled in `open_let`")
            }
        }
    }

    fn open_write_assign(&mut self, ty: &Ty, name: &str) {
        self.w.text(&format!("{name} = "));
        self.ctx.synth = true;
        if let Ty::Optional(payload) = ty {
            if !matches!(&**payload, Ty::Optional(_)) && self.pick(2) == 0 {
                self.expr(payload, MAX_SIZE);
            } else {
                self.w.text("Some(");
                self.expr(payload, MAX_SIZE);
                self.w.text(")");
            }
        } else {
            self.expr(ty, MAX_SIZE);
        }
    }

    fn open_write_element(&mut self, ty: &Ty, name: &str) {
        let Ty::Array(element) = ty else {
            unreachable!("`OpenUse::WriteElement` should only run on arrays")
        };
        self.w.text(&format!("{name}[0] = "));
        self.ctx.synth = true;
        if let Ty::Optional(payload) = &**element {
            if !matches!(&**payload, Ty::Optional(_)) && self.pick(2) == 0 {
                self.expr(payload, MAX_SIZE);
            } else {
                self.w.text("Some(");
                self.expr(payload, MAX_SIZE);
                self.w.text(")");
            }
        } else {
            self.expr(element, MAX_SIZE);
        }
    }

    fn open_match_pattern(&mut self, ty: &Ty, name: &str, variant: bool) {
        let pattern = if variant {
            let Ty::Optional(inner) = ty else {
                unreachable!("`MatchVariant` should only run on optional enums")
            };
            let Ty::Enum { id, .. } = &**inner else {
                unreachable!("`MatchVariant` should only run on enum payloads")
            };
            let var_idx = self.pick(self.scope.enums[*id].variants.len());
            let (var_name, arity) = {
                let v = &self.scope.enums[*id].variants[var_idx];
                (v.name.clone(), v.fields.len())
            };
            let inner_pat = if arity == 0 {
                format!("E{id}.{var_name}")
            } else {
                let underscores = vec!["_"; arity].join(", ");
                format!("E{id}.{var_name}({underscores})")
            };
            format!("Some({inner_pat})")
        } else if let Ty::Optional(inner) = ty {
            let lit = self.open_match_literal(inner);
            format!("Some({lit})")
        } else {
            self.open_match_literal(ty)
        };
        self.w.text(&format!("let _ = (match {name} "));
        self.blocks += 1;
        self.w.open();
        self.w.line();
        self.w.text(&format!("{pattern} => 1"));
        self.w.line();
        self.w.text("_ => 2");
        self.w.close();
        self.blocks -= 1;
        self.w.text(")");
    }

    fn open_mut_arg(&mut self, ty: &Ty, name: &str) {
        if self.scope.mut_gfunc.is_none() {
            self.with_open_helpers(Self::declare_open_mut_generic);
        }
        let callee = self
            .scope
            .mut_gfunc
            .clone()
            .expect("`OpenUse::MutArg` should only run when `mut_gfunc` is declared");
        let other = self.scope.local();
        let written = self.spell(ty);
        self.w.text(&format!("let mut {other}: {written} = "));
        self.expr(ty, MAX_SIZE);
        self.w.line();
        self.cost.statement();
        let args = if self.pick(2) == 0 {
            format!("mut {name}, mut {other}")
        } else {
            format!("mut {other}, mut {name}")
        };
        self.w.text(&format!("{callee}({args})"));
    }

    fn pick_open_use(&mut self, ty: &Ty) -> OpenUse {
        if matches!(ty, Ty::Array(inner) if matches!(**inner, Ty::String)) && self.pick(4) == 0 {
            return OpenUse::DependentIf;
        }
        let mut uses = vec![OpenUse::Required, OpenUse::If, OpenUse::WriteAssign];
        if !self.ctx.one_line && self.blocks < MAX_BLOCKS {
            if self.nesting < 3 {
                uses.push(OpenUse::Match);
            }
            if self.loop_fits(ty, MAX_SIZE) {
                uses.push(OpenUse::Break);
            }
            if matches!(ty, Ty::Int(IntType::I64))
                || matches!(
                    ty,
                    Ty::Optional(inner)
                        if matches!(&**inner, Ty::Int(IntType::I64) | Ty::Bool | Ty::Char | Ty::String)
                )
            {
                uses.push(OpenUse::MatchLiteral);
            }
            if matches!(
                ty,
                Ty::Optional(inner) if matches!(&**inner, Ty::Enum { applied: None, .. })
            ) {
                uses.extend([
                    OpenUse::MatchVariant,
                    OpenUse::MatchVariant,
                    OpenUse::MatchVariant,
                ]);
            }
            uses.extend([OpenUse::OrPattern, OpenUse::OrPattern]);
        }
        if ty.least() <= MAX_SIZE / 4 {
            uses.push(OpenUse::Array);
        }
        if matches!(ty, Ty::Optional(_)) {
            uses.push(OpenUse::Coalesce);
        }
        if !self.scope.contains_class(ty) {
            uses.push(OpenUse::Binary);
        }
        if !self.open_gcallees(ty).is_empty() {
            uses.push(OpenUse::GenericCall);
        }
        if let Ty::Array(elem) = ty {
            uses.extend([
                OpenUse::WritePush,
                OpenUse::ReceiverLen,
                OpenUse::ReceiverContains,
            ]);
            if !self.scope.contains_class(elem) && matches!(&**elem, Ty::Optional(_) | Ty::Int(_)) {
                uses.push(OpenUse::WriteElement);
            }
        }
        if self.has_open_field_target() {
            uses.extend([OpenUse::WriteField, OpenUse::WriteField]);
        }
        uses.push(OpenUse::MutArg);
        if matches!(ty, Ty::Int(IntType::I64)) {
            uses.push(OpenUse::ToAny);
        }
        uses[self.pick(uses.len())]
    }

    /// `let [mut] v[: T] = e` of the type `ty`.
    pub(crate) fn let_typed(&mut self, ty: Ty, mutable: bool) {
        let name = self.scope.local();
        let keyword = if mutable { "let mut" } else { "let" };
        self.w.text(&format!("{keyword} "));
        let start = self.here();
        self.w.text(&name);
        // `echo` is a name that `dbg` and others may use, so a rename of it is no mistake.
        if name != "echo" {
            self.record(Kind::Declaration, start..start + name.len(), start);
        }
        // A value of a type the checker infers needs one where it is not written.
        let written = ty.inferred() || self.pick(2) == 1;
        if written {
            let written = self.spell(&ty);
            self.w.text(&format!(": {written}"));
        }
        self.w.text(" = ");
        if mutable && let Ty::Array(element) = &ty {
            let element = (**element).clone();
            return self.array_let(name, ty, &element);
        }
        let (base, room, grow) = self.local_sizes(&ty, mutable);
        self.ctx.typed = written;
        let init = if written {
            self.declared(&ty, base)
        } else {
            self.expr(&ty, base)
        };
        let base = if mutable { base } else { init.size };
        let mut var = Self::sized_var(name, ty, mutable, (base, room, grow), self.cost.depth());
        var.len = init.len;
        if let Ty::Array(_) = var.ty {
            // An element holds at most what the array does but for its slots.
            var.elem = init.size - init.len;
        }
        debug_assert!(var.size <= MAX_SIZE, "a value may reach {}", var.size);
        self.scope.vars.push(var);
    }

    /// The base, room and growth of a local of type `ty` before its first value (`sized_var`).
    fn local_sizes(&mut self, ty: &Ty, mutable: bool) -> (u64, u64, u64) {
        let (base, room) = match (ty, mutable) {
            (Ty::String, true) => (SIZES[self.pick(SIZES.len())], SIZES[self.pick(SIZES.len())]),
            (_, true) if ty.sized() => (self.size_for(ty, &SIZES), 0),
            (_, false) if ty.sized() => (MAX_SIZE, 0),
            _ => (0, 0),
        };
        (base, room, self.optional_growth(ty, mutable, base))
    }

    /// The local `name` of `ty` with the `(base, room, grow)` that `local_sizes` gave.
    fn sized_var(
        name: String,
        ty: Ty,
        mutable: bool,
        (base, room, grow): (u64, u64, u64),
        depth: usize,
    ) -> Var {
        let mut var = Var::new(name, ty, mutable, base, room, depth);
        var.size += grow;
        var.grow = grow;
        var
    }

    /// The literal or fill of a mutable array of `len` elements, each at most `base` but for
    /// what `+=` adds to them, all of them within the `string` elements' room.
    pub(crate) fn array_let(&mut self, name: String, ty: Ty, element: &Ty) {
        const BASES: [u64; 3] = [0, 16, 64];
        let base = if element.sized() {
            element.floor() + BASES[self.pick(BASES.len())]
        } else {
            0
        };
        let fill = self.pick(2) == 1 && !element.shared();
        let len = self.upto((MAX_SIZE / (1 + base)).min(if fill { MAX_BOUND } else { 4 }));
        let size = array_size(len, base);
        let rooms: Vec<u64> = SIZES
            .into_iter()
            .filter(|room| *element == Ty::String && size + room <= MAX_SIZE || *room == 0)
            .collect();
        let room = rooms[self.pick(rooms.len())];
        // Only an array of a type with no class object takes a `push`, and it has room for a few.
        let grow = if self.scope.contains_class(element) || size + room + GROW > MAX_SIZE {
            0
        } else {
            GROW
        };
        self.w.text("[");
        if fill {
            self.expr(element, base);
            self.w.text(&format!("; {len}"));
        } else {
            for i in 0..len {
                if i > 0 {
                    self.w.text(", ");
                }
                self.expr(element, base);
            }
        }
        self.w.text("]");
        let mut var = Var::new(name, ty, true, base, room, self.cost.depth());
        var.size = size + room + grow;
        var.elem += grow;
        var.grow = grow;
        var.len = len;
        self.scope.vars.push(var);
    }

    /// The growth that `?.push` may take from a local of type `ty` whose first value reaches
    /// `size`: a mutable optional array of a type with no class object, when `size` leaves room
    /// for it within `MAX_SIZE`. It pushes whether the optional holds an array or `None`.
    pub(crate) fn optional_growth(&self, ty: &Ty, mutable: bool, size: u64) -> u64 {
        match ty {
            Ty::Optional(payload)
                if mutable
                    && matches!(&**payload, Ty::Array(element) if !self.scope.contains_class(element))
                    && size + GROW <= MAX_SIZE =>
            {
                GROW
            }
            _ => 0,
        }
    }

    /// Whether an element of `var` may take an assignment: a mutable array with an element,
    /// of a type that holds no class object (decision 4).
    pub(crate) fn settable(&self, var: &Var) -> bool {
        has_elements(var)
            && matches!(&var.ty, Ty::Array(element) if !self.scope.contains_class(element))
    }

    /// The places a `push` may append to. A mutable array takes a `push` when its type holds no
    /// class object (decision 4). Its growth must cover a slot and the smallest element, at each
    /// run. The same holds for an element of a mutable array of such arrays, and for a mutable
    /// optional array, which `?.` pushes to where it holds one. An element of a mutable array of
    /// optional arrays takes a `?.` push on the same terms. A `mut` array field, or optional
    /// array field, takes a guarded `push` when its elements have no size. One more element is
    /// then one more size. A local that holds an optional class object takes the same guarded
    /// `push` through `?.`.
    pub(crate) fn push_targets(&self) -> Vec<Push> {
        let mut targets = Vec::new();
        for (v, var) in self.scope.vars.iter().enumerate() {
            // What one run of a `push` may add, and whether it covers a slot and `element`.
            let covers = |element: &Ty| {
                let room = var.grow / self.cost.times_since(var.loops).max(1);
                room > element.floor()
            };
            match &var.ty {
                Ty::Array(element) if var.assignable && !self.scope.contains_class(element) => {
                    if covers(element) {
                        targets.push(Push::Local(v));
                    }
                    if has_elements(var) {
                        match &**element {
                            Ty::Array(inner) if covers(inner) => targets.push(Push::Element(v)),
                            Ty::Optional(payload) if matches!(&**payload, Ty::Array(inner) if covers(inner)) =>
                            {
                                targets.push(Push::OptionalElement(v));
                            }
                            _ => {}
                        }
                    }
                }
                Ty::Optional(payload) => match &**payload {
                    Ty::Array(element)
                        if var.assignable
                            && !self.scope.contains_class(element)
                            && covers(element) =>
                    {
                        targets.push(Push::Optional(v));
                    }
                    Ty::Class { id, .. } => targets.extend(self.field_pushes(v, *id, true)),
                    _ => {}
                },
                Ty::Class { id, .. } => targets.extend(self.field_pushes(v, *id, false)),
                _ => {}
            }
        }
        targets
    }

    /// The pushes onto the `mut` array fields of the class `id`, which the local `v` holds, or
    /// holds an optional of when `through`. A field may be an optional array. Only a field whose
    /// elements have no size takes one.
    fn field_pushes(&self, v: usize, id: usize, through: bool) -> Vec<Push> {
        let fields = self.scope.classes[id].fields.iter().enumerate();
        fields
            .filter(|(_, field)| {
                let array = match &field.ty {
                    Ty::Optional(payload) => &**payload,
                    ty => ty,
                };
                matches!(array, Ty::Array(element) if !element.sized())
                    && self.scope.target_field(field)
            })
            .map(|(f, _)| {
                if through {
                    Push::Through(v, id, f)
                } else {
                    Push::Field(v, id, f)
                }
            })
            .collect()
    }

    /// `v.push(e)`, `v[i].push(e)`, `v[i]?.push(e)`, `v?.push(e)` or `if v.g.len() < cap {
    /// v.g.push(e) }`. A push adds `e` and its slot to the size of the array. That size comes out
    /// of the growth of the local that holds the array, at each run of every loop since its
    /// declaration. A field has no growth. Its guard keeps its length, which is its size, within
    /// its cap. Through `?.`, or for an optional array field, the guard is
    /// `(v?.g?.len() ?? 0) < cap` or `(v.g?.len() ?? 0) < cap`, and the push is `?.push(e)`.
    pub(crate) fn push_stmt(&mut self) {
        let targets = self.push_targets();
        let target = targets[self.pick(targets.len())];
        match target {
            Push::Local(v) => {
                let name = self.scope.vars[v].name.clone();
                let Ty::Array(element) = self.scope.vars[v].ty.clone() else {
                    unreachable!("only an array takes a push")
                };
                self.w.text(&format!("{name}.push("));
                self.pushed(v, &element);
            }
            Push::Optional(v) => {
                let name = self.scope.vars[v].name.clone();
                let Ty::Optional(payload) = self.scope.vars[v].ty.clone() else {
                    unreachable!("only an optional takes a `?.` push")
                };
                let Ty::Array(element) = *payload else {
                    unreachable!("only an optional array takes a `?.` push")
                };
                self.w.text(&format!("{name}?.push("));
                // The argument runs only when `v` holds an array.
                self.conditionally(|g| g.pushed(v, &element));
            }
            Push::Element(v) => {
                let (name, len) = {
                    let var = &self.scope.vars[v];
                    (var.name.clone(), var.len)
                };
                let Ty::Array(inner) = self.scope.vars[v].ty.clone() else {
                    unreachable!("only an array has elements")
                };
                let Ty::Array(element) = *inner else {
                    unreachable!("only an array of arrays takes a push onto an element")
                };
                let at = self.upto(len - 1);
                self.w.text(&format!("{name}[{at}].push("));
                self.pushed(v, &element);
            }
            Push::OptionalElement(v) => {
                let (name, len) = {
                    let var = &self.scope.vars[v];
                    (var.name.clone(), var.len)
                };
                let Ty::Array(inner) = self.scope.vars[v].ty.clone() else {
                    unreachable!("only an array has elements")
                };
                let Ty::Optional(payload) = *inner else {
                    unreachable!("only an array of optionals takes a `?.` push onto an element")
                };
                let Ty::Array(element) = *payload else {
                    unreachable!("only an optional array takes a `?.` push")
                };
                let at = self.upto(len - 1);
                self.w.text(&format!("{name}[{at}]?.push("));
                // The argument runs only when the element holds an array.
                self.conditionally(|g| g.pushed(v, &element));
            }
            Push::Field(v, class, f) | Push::Through(v, class, f) => {
                let through = matches!(target, Push::Through(..));
                let field = &self.scope.classes[class].fields[f];
                // An optional array field takes `?.` as an optional object does.
                let (element, optional) = match field.ty.clone() {
                    Ty::Array(element) => (*element, false),
                    Ty::Optional(payload) => match *payload {
                        Ty::Array(element) => (*element, true),
                        _ => unreachable!("only an optional array field takes a push"),
                    },
                    _ => unreachable!("only an array field takes a push"),
                };
                let chained = through || optional;
                let place = format!(
                    "{}{}.{}",
                    self.scope.vars[v].name,
                    if through { "?" } else { "" },
                    field.name
                );
                // An absent object or field has no length: the guard reads it as 0, so the push
                // runs and does nothing.
                let len = if chained {
                    format!("({place}?.len() ?? 0)")
                } else {
                    format!("{place}.len()")
                };
                self.w.text(&format!("if {len} < {} ", field.cap));
                self.conditionally(|g| {
                    g.open_block();
                    g.w.line();
                    g.cost.statement();
                    g.w.text(&format!("{place}{}.push(", if chained { "?" } else { "" }));
                    g.expr(&element, 0);
                    g.w.text(")");
                    g.close_block();
                });
            }
        }
    }

    /// The argument of a `push` onto `v`, an element of type `element`, and the `)`. It is as
    /// large as the growth allows at each run, and takes the growth it uses; while it is written,
    /// the growth and the room are empty, so that a `push` or a `+=` inside it adds nothing.
    fn pushed(&mut self, v: usize, element: &Ty) {
        const MOST: u64 = 64;
        let times = self.cost.times_since(self.scope.vars[v].loops);
        // The growth covers the slot and the smallest value (`push_targets`).
        let most = self.scope.vars[v].grow / times.max(1) - 1;
        let max = most.min(MOST).max(element.floor());
        let (room, grow) = {
            let var = &mut self.scope.vars[v];
            (std::mem::take(&mut var.room), std::mem::take(&mut var.grow))
        };
        let added = self.expr(element, max);
        self.w.text(")");
        let var = &mut self.scope.vars[v];
        (var.room, var.grow) = (room, grow);
        var.push(1 + added.size, times);
    }

    /// `v.g = e`, or `v.g op= e` of a number: a `string` takes only `=`, as its cap leaves it no
    /// room to grow. Through `?.`, `v?.g = e`, its right side runs only when `v` holds an object
    /// (ADR 0037).
    pub(crate) fn set_field(&mut self) {
        let targets = self.field_targets();
        let (v, class, f) = targets[self.pick(targets.len())];
        let field = &self.scope.classes[class].fields[f];
        let (ty, cap) = (field.ty.clone(), field.cap);
        let through = matches!(self.scope.vars[v].ty, Ty::Optional(_));
        self.w.text(&format!(
            "{}{}.{}",
            self.scope.vars[v].name,
            if through { "?" } else { "" },
            field.name
        ));
        let write = |g: &mut Self| {
            if matches!(ty, Ty::Int(_) | Ty::Float(_)) && g.pick(3) != 0 {
                g.compound_by(&ty);
            } else {
                g.w.text(" = ");
                g.expr(&ty, cap);
            }
        };
        if through {
            self.conditionally(write);
        } else {
            write(self);
        }
    }

    /// The fields an assignment may target, each as its local, class and index there: a
    /// `mut` field of a type that holds no class object (decision 4). The local may hold an
    /// optional of the object, which `?.` goes through.
    pub(crate) fn field_targets(&self) -> Vec<(usize, usize, usize)> {
        let mut targets = Vec::new();
        for (v, var) in self.scope.vars.iter().enumerate() {
            let id = match &var.ty {
                Ty::Class { id, .. } => *id,
                Ty::Optional(payload) => match **payload {
                    Ty::Class { id, .. } => id,
                    _ => continue,
                },
                _ => continue,
            };
            for (f, field) in self.scope.classes[id].fields.iter().enumerate() {
                if self.scope.target_field(field) {
                    targets.push((v, id, f));
                }
            }
        }
        targets
    }

    /// The fields a write may target. They are in the struct locals that the body may change,
    /// and in the elements of the array locals of structs that it may change. A target is each
    /// field, and each field of a struct in a field, down to `MAX_DEPTH` levels. A field that
    /// holds a class object is no target (decision 4), but a field of a struct inside it may be.
    /// The root is a `let mut` or a `mut` parameter, which is the one rule for a write (S3).
    pub(crate) fn struct_paths(&self) -> Vec<StructPath> {
        let mut paths = Vec::new();
        for (root, var) in self.scope.vars.iter().enumerate() {
            let (id, element) = match &var.ty {
                Ty::Struct { id, .. } if var.assignable => (*id, false),
                Ty::Array(element) if self.settable(var) => match **element {
                    Ty::Struct { id, .. } => (id, true),
                    _ => continue,
                },
                _ => continue,
            };
            self.field_paths(root, element, &mut vec![(id, 0)], &mut paths);
        }
        paths
    }

    /// The paths below the struct that the last step of `steps` names, whose field index it
    /// does not set yet, into `paths`.
    pub(crate) fn field_paths(
        &self,
        root: usize,
        element: bool,
        steps: &mut Vec<(usize, usize)>,
        paths: &mut Vec<StructPath>,
    ) {
        let (id, _) = *steps.last().expect("a path should hold a step");
        for (f, field) in self.scope.structs[id].fields.iter().enumerate() {
            steps.last_mut().expect("a path should hold a step").1 = f;
            if self.scope.struct_field_writable(field) {
                paths.push(StructPath {
                    root,
                    element,
                    at: 0,
                    steps: steps.clone(),
                });
            }
            if let Ty::Struct { id: inner, .. } = field.ty
                && steps.len() < MAX_DEPTH
            {
                steps.push((inner, 0));
                self.field_paths(root, element, steps, paths);
                steps.pop();
            }
        }
    }

    /// The text of `path`: the local, an element of it, and the field names.
    pub(crate) fn path_text(&self, path: &StructPath) -> String {
        let root = &self.scope.vars[path.root].name;
        let element = if path.element {
            format!("[{}]", path.at)
        } else {
            String::new()
        };
        let names: Vec<&str> = (path.steps.iter())
            .map(|&(id, f)| self.scope.structs[id].fields[f].name.as_str())
            .collect();
        format!("{root}{element}.{}", names.join("."))
    }

    /// A write to a field of a struct, at any depth: `p = e`, `p op= e` of a number, or, for an
    /// array field whose elements have no size, `if p.len() < cap { p.push(e) }` and
    /// `if p.len() > k { p[k] = e }`. The guard keeps the length of a field in its cap, and an
    /// index in bounds: the length of a field is not kept (S3).
    pub(crate) fn set_struct_field(&mut self) {
        let paths = self.struct_paths();
        let mut path = paths[self.pick(paths.len())].clone();
        if path.element {
            let len = self.scope.vars[path.root].len;
            path.at = self.upto(len - 1);
        }
        let Field { ty, cap, .. } = path.field(&self.scope).clone();
        let text = self.path_text(&path);
        let element = match &ty {
            Ty::Array(element) if !element.sized() && !self.scope.contains_class(element) => {
                Some((**element).clone())
            }
            _ => None,
        };
        match element {
            Some(element) if self.pick(3) == 0 => {
                self.w.text(&format!("if {text}.len() < {cap} "));
                self.conditionally(|g| {
                    g.open_block();
                    g.w.line();
                    g.cost.statement();
                    g.w.text(&format!("{text}.push("));
                    g.expr(&element, 0);
                    g.w.text(")");
                    g.close_block();
                });
            }
            Some(element) if self.pick(2) == 0 => {
                let at = self.upto(2);
                self.w.text(&format!("if {text}.len() > {at} "));
                self.conditionally(|g| {
                    g.open_block();
                    g.w.line();
                    g.cost.statement();
                    g.w.text(&format!("{text}[{at}] = "));
                    g.expr(&element, 0);
                    g.close_block();
                });
            }
            _ => {
                self.w.text(&text);
                if matches!(ty, Ty::Int(_) | Ty::Float(_)) && self.pick(3) != 0 {
                    // The checker reads the element before the right operand, which may panic.
                    self.ctx.effect |= path.element;
                    self.compound_by(&ty);
                } else {
                    self.w.text(" = ");
                    self.expr(&ty, cap);
                }
            }
        }
    }

    /// The places a compound assignment may target: a local, `false`, or one of its elements,
    /// `true`.
    fn compound_targets(&self) -> Vec<(usize, bool)> {
        let vars = &self.scope.vars;
        (0..vars.len())
            .filter_map(|v| {
                let var = &vars[v];
                match &var.ty {
                    ty if !var.assignable || !compoundable(ty) => None,
                    Ty::Array(_) if var.len == 0 => None,
                    Ty::Array(_) => Some((v, true)),
                    _ => Some((v, false)),
                }
            })
            .collect()
    }

    /// `v op= e` on a number, or `v += e` on a `string`, whose room is what each run of it,
    /// in every loop since `v`'s declaration, takes; or the same on an element of an array.
    pub(crate) fn compound(&mut self) {
        let targets = self.compound_targets();
        let (v, element) = targets[self.pick(targets.len())];
        self.compound_at(v, element);
    }

    /// `compound` of the local `v`, or of an element of it if `element`.
    fn compound_at(&mut self, v: usize, element: bool) {
        let (mut name, mut ty, loops, len) = {
            let var = &self.scope.vars[v];
            (var.name.clone(), var.ty.clone(), var.loops, var.len)
        };
        if element {
            name = format!("{name}[{}]", self.upto(len - 1));
            if let Ty::Array(inner) = ty {
                ty = *inner;
            }
            // The checker reads the element before the right operand, unless it is an append of
            // an operand that cannot exit, and that read may panic.
            self.ctx.effect = true;
        }
        if ty == Ty::String {
            let times = self.cost.times_since(loops);
            self.w.text(&format!("{name} += "));
            let max = self.scope.vars[v].append_max(times);
            // While `e` is written, `v` reads at its full size, and a `+=` in `e` adds nothing.
            let room = std::mem::take(&mut self.scope.vars[v].room);
            let added: Info = self.expr(&Ty::String, max);
            let var = &mut self.scope.vars[v];
            var.room = room;
            var.append(added.size, times);
        } else {
            self.w.text(&name);
            self.compound_by(&ty);
        }
    }

    /// ` op= e` of a number of type `ty`. A `*=` in a loop soon overflows, so it comes 1 in 8.
    fn compound_by(&mut self, ty: &Ty) {
        if self.pick(8) == 7 {
            self.w.text(" *= ");
        } else {
            self.one_of(OPS);
        }
        self.right_operand(ty);
    }

    /// `if c { ... } [else if d { ... }] [else { ... }]`. Every branch but an `else` may end in
    /// a jump: an `if` that cannot finish leaves a value block after it no value (E0043). If
    /// `last`, the block's last statement, every branch ends in a jump and the `else` is there.
    fn if_stmt(&mut self, last: bool) {
        #[cfg(test)]
        if last {
            self.leaving_if_depth = self.leaving_if_depth.max(self.blocks);
        }
        let branch = |g: &mut Self| {
            if last {
                g.jumping_block();
            } else {
                g.statement_block(true);
            }
        };
        self.w.text("if ");
        let cond_start = self.w.at();
        let (_, binding) = self.condition();
        let cond = cond_start..self.w.at();
        let mut arms = Vec::new();
        self.conditionally(|g| {
            g.w.text(" ");
            let vars = g.scope.vars.len();
            g.scope.vars.extend(binding);
            let arm = g.w.at();
            branch(g);
            arms.push(arm..g.w.at());
            g.scope.vars.truncate(vars);
            while g.pick(3) == 2 && g.spend(1) {
                g.w.text(" else if ");
                g.expr(&Ty::Bool, 0);
                g.w.text(" ");
                branch(g);
                // Only an `if` with one `else` and no `else if` swaps.
                arms.clear();
            }
            if last || g.pick(2) == 1 {
                g.w.text(" else ");
                let arm = g.w.at();
                if last {
                    g.jumping_block();
                } else {
                    g.statement_block(false);
                }
                arms.push(arm..g.w.at());
            }
        });
        self.swap(cond, &arms);
    }

    /// `let mut c = n` and `while c > 0 [&& cond] { c -= 1 ... }`: at most `MAX_BOUND` runs of
    /// the body, and one more of the condition (decision 5).
    fn while_stmt(&mut self) {
        self.spend(2);
        let bound = self.upto(MAX_BOUND);
        let counter = self.scope.fresh("v");
        self.w.text(&format!("let mut {counter} = {bound}"));
        self.w.line();
        self.cost.statement();
        let label = self.label();
        self.w.text(&format!("while {counter} > 0"));
        let var = counter_var(counter.clone(), Ty::Int(IntType::I64), 0, self.cost.depth());
        self.scope.vars.push(var);
        self.conditionally(|g| {
            // Now and then, as another condition may end the loop before its body runs.
            if g.pick(4) == 3 {
                g.w.text(" && ");
                g.cost.enter_condition(bound);
                g.in_header(|g| g.expr(&Ty::Bool, 0));
                g.cost.exit_loop();
            }
            g.w.text(" ");
            g.cost.enter_loop(bound);
            g.loop_body(label, &format!("{counter} -= 1"), None);
            g.cost.exit_loop();
        });
    }

    /// `let mut c = n` and `loop { if c == 0 { break [v] } c -= 1 ... }`: `while_stmt`'s
    /// bounds, with the guard as the `while`'s condition. With `value`, the `loop` is a value
    /// whose `break`s each give one; gives the most size they gave.
    fn loop_stmt(&mut self, value: Option<Value>) -> u64 {
        self.spend(2);
        let bound = self.upto(MAX_BOUND);
        let counter = self.scope.fresh("v");
        self.w.text(&format!("let mut {counter} = {bound}"));
        self.w.line();
        self.cost.statement();
        let label = self.label();
        self.w.text("loop ");
        let var = counter_var(counter.clone(), Ty::Int(IntType::I64), 0, self.cost.depth());
        self.scope.vars.push(var);
        self.conditionally(|g| {
            g.open_loop(label, value);
            g.w.line();
            g.cost.enter_condition(bound);
            g.cost.statement();
            g.w.text(&format!("if {counter} == 0 {{ "));
            let at = g.jumps.loops.len() - 1;
            g.loop_jump("break", at, false);
            g.w.text(" }");
            g.cost.exit_loop();
            g.cost.enter_loop(bound);
            g.w.line();
            g.cost.statement();
            g.w.text(&format!("{counter} -= 1"));
            g.stmts(true);
            g.cost.exit_loop();
            g.close_loop()
        })
    }

    /// `loop` value with `open` placed as one of two `break` values.
    fn loop_stmt_open(&mut self, value: &Value, open: &super::OpenLocal) -> u64 {
        debug_assert_eq!(open.ty, value.ty, "open loop local should match break type");
        self.spend(2);
        let bound = self.upto(MAX_BOUND);
        let counter = self.scope.fresh("v");
        self.w.text(&format!("let mut {counter} = {bound}"));
        self.w.line();
        self.cost.statement();
        self.w.text("loop ");
        let open_break = self.pick(2);
        let var = counter_var(counter.clone(), Ty::Int(IntType::I64), 0, self.cost.depth());
        self.scope.vars.push(var);
        let mut size = 0;
        self.conditionally(|g| {
            g.open_block();
            g.w.line();
            g.cost.enter_condition(bound);
            g.cost.statement();
            g.w.text(&format!("if {counter} == 0 {{ break "));
            if open_break == 0 {
                g.w.text(&open.name);
                size = size.max(open.info.size);
            } else {
                g.ctx.synth = true;
                size = size.max(g.expr(&value.ty, value.max).size);
            }
            g.w.text(" }");
            g.cost.exit_loop();
            g.cost.enter_loop(bound);
            g.w.line();
            g.cost.statement();
            g.w.text(&format!("{counter} -= 1"));
            g.w.line();
            g.cost.statement();
            g.w.text("break ");
            if open_break == 1 {
                g.w.text(&open.name);
                size = size.max(open.info.size);
            } else {
                g.ctx.synth = true;
                size = size.max(g.expr(&value.ty, value.max).size);
            }
            g.cost.exit_loop();
            g.close_block();
        });
        size
    }

    /// `({ let mut c = n loop { ... } })`, a `loop` value of type `ty` (`loop_stmt`), at most
    /// `max`: no jump leaves it but its own `break`s.
    pub(crate) fn loop_value(&mut self, ty: &Ty, max: u64, synth: bool) -> Info {
        let jumps = std::mem::take(&mut self.jumps);
        self.w.text("(");
        self.open_block();
        self.w.line();
        let size = self.loop_stmt(Some(Value {
            ty: ty.clone(),
            max,
            // Below a later branch of an untyped `if`, the checker may give no expected type to a
            // `break` of an optional: `break None` needs one, so the value is self-typed.
            synth: synth || (self.ctx.untyped_branch && matches!(ty, Ty::Optional(_) | Ty::Int(_))),
        }));
        self.close_block();
        self.w.text(")");
        self.jumps = jumps;
        Info {
            size,
            pure: false,
            len: 0,
            folds: false,
            value: None,
        }
    }

    /// `loop_value` with `open` placed as one of its `break` values.
    pub(crate) fn loop_value_open(&mut self, ty: &Ty, max: u64, open: &super::OpenLocal) -> Info {
        let jumps = std::mem::take(&mut self.jumps);
        self.w.text("(");
        self.open_block();
        self.w.line();
        let value = Value {
            ty: ty.clone(),
            max,
            synth: true,
        };
        let size = self.loop_stmt_open(&value, open);
        self.close_block();
        self.w.text(")");
        self.jumps = jumps;
        Info {
            size,
            pure: false,
            len: 0,
            folds: false,
            value: None,
        }
    }

    /// Now and then a fresh loop label, written before the loop's keyword.
    fn label(&mut self) -> Option<String> {
        if self.pick(4) != 3 {
            return None;
        }
        let label = self.scope.fresh("l");
        self.w.text(&format!("{label}: "));
        Some(label)
    }

    /// `let mut c = n` and `while let p = (if c > 0 { e } else { None }) { c -= 1 ... }`:
    /// `while_stmt`'s bounds, and `p` a `let_pattern`, which may bind each `e`; or, half the
    /// time an enum holds itself, `while_chain`.
    fn while_let(&mut self) {
        self.spend(2);
        let chains = self.chains();
        if !chains.is_empty() && self.pick(2) == 1 {
            let (id, variant) = chains[self.pick(chains.len())];
            return self.while_chain(id, variant);
        }
        let bound = self.upto(MAX_BOUND);
        let counter = self.scope.fresh("v");
        self.w.text(&format!("let mut {counter} = {bound}"));
        self.w.line();
        self.cost.statement();
        let payload = match self.bare_type() {
            Ty::Optional(payload) => *payload,
            ty => ty,
        };
        // A `None` pattern would match only once the counter stops the loop, so it never ends.
        let (pattern, name) = self.let_pattern(&payload, false);
        let label = self.label();
        self.w
            .text(&format!("while let {pattern} = (if {counter} > 0 {{ "));
        let var = counter_var(counter.clone(), Ty::Int(IntType::I64), 0, self.cost.depth());
        self.scope.vars.push(var);
        self.conditionally(|g| {
            g.cost.enter_condition(bound);
            // The value has no expected type, and an `if` takes the type of its first branch.
            g.ctx.synth = true;
            let value = g.in_header(|g| g.expr(&payload, MAX_SIZE));
            g.cost.exit_loop();
            g.w.text(" } else { None }) ");
            let loops = g.cost.depth() + 1;
            let binding = name.map(|name| Var::new(name, payload, false, value.size, 0, loops));
            g.cost.enter_loop(bound);
            g.loop_body(label, &format!("{counter} -= 1"), binding);
            g.cost.exit_loop();
        });
    }

    /// The variants a `while let` can walk a chain of: each enum's and variant's index, where
    /// the variant's first field holds the enum itself.
    fn chains(&self) -> Vec<(usize, usize)> {
        let mut chains = Vec::new();
        for (id, e) in self.scope.enums.iter().enumerate() {
            for (v, variant) in e.variants.iter().enumerate() {
                if matches!(variant.fields.first(), Some(Ty::Enum { id: own, .. }) if *own == id) {
                    chains.push((id, v));
                }
            }
        }
        chains
    }

    /// `let mut c = E.V(E.V(... end ...), ...)`, a chain of at most `MAX_BOUND` nodes of the
    /// variant `variant` of the enum `id` that ends in another variant, and
    /// `while let V(t, ...) = c { c = t ... }`, which takes one node a run, so runs once a node
    /// (decision 5).
    pub(crate) fn while_chain(&mut self, id: usize, variant: usize) {
        let ty = self.scope.enum_ty(id);
        let nodes = self.upto(MAX_BOUND);
        let chain = self.scope.fresh("v");
        self.w.text(&format!("let mut {chain} = "));
        let size = self.chain(&ty, variant, nodes);
        self.w.line();
        self.cost.statement();
        let (name, fields) = {
            let variant = &self.scope.enums[id].variants[variant];
            (variant.name.clone(), variant.fields.clone())
        };
        let loops = self.cost.depth() + 1;
        let rest = self.scope.fresh("v");
        let mut parts = vec![rest.clone()];
        let mut vars = vec![Var::new(rest.clone(), ty.clone(), false, size, 0, loops)];
        for field in &fields[1..] {
            if self.pick(2) == 0 {
                parts.push("_".to_string());
            } else {
                let bound = self.scope.fresh("v");
                let most = field.within(size);
                vars.push(Var::new(
                    bound.clone(),
                    field.clone(),
                    false,
                    most,
                    0,
                    loops,
                ));
                parts.push(bound);
            }
        }
        let qualifier = if self.pick(2) == 0 {
            String::new()
        } else {
            format!("{}.", ty.bare())
        };
        let label = self.label();
        self.w.text(&format!(
            "while let {qualifier}{name}({}) = {chain} ",
            parts.join(", ")
        ));
        let var = counter_var(chain.clone(), ty, size, self.cost.depth());
        self.scope.vars.push(var);
        self.conditionally(|g| {
            g.cost.enter_loop(nodes);
            g.loop_body(label, &format!("{chain} = {rest}"), vars);
            g.cost.exit_loop();
        });
    }

    /// A chain of `nodes` nodes of the variant `variant` of the enum `ty`, each holding the
    /// next in its first field, then a value of another variant; each of them within a ninth
    /// of `MAX_SIZE`. Gives its size.
    fn chain(&mut self, ty: &Ty, variant: usize, nodes: u64) -> u64 {
        const ROOM: u64 = MAX_SIZE / (MAX_BOUND + 1);
        if nodes == 0 {
            return self.variant(ty, ROOM, Some(variant)).size;
        }
        let Ty::Enum { id, .. } = *ty else {
            unreachable!("only an enum has variants")
        };
        let (name, fields, labels) = {
            let variant = &self.scope.enums[id].variants[variant];
            (
                variant.name.clone(),
                variant.fields.clone(),
                variant.labels.clone(),
            )
        };
        self.w.text(&format!("{ty}.{name}("));
        let label = |f: usize| labels.get(f).map(|label| format!("{label}: "));
        self.w.text(&label(0).unwrap_or_default());
        let next = self.chain(ty, variant, nodes - 1);
        let mut left = ROOM - 1;
        for f in 1..fields.len() {
            self.w.text(", ");
            self.w.text(&label(f).unwrap_or_default());
            let later: u64 = fields[f + 1..].iter().map(Ty::floor).sum();
            left -= self.expr(&fields[f], left - later).size;
        }
        self.w.text(")");
        next + ROOM - left
    }

    /// `for v in a..b` or `for v in a..=b`, with literal ends at most `MAX_BOUND` apart, now
    /// and then at an end of `i64`'s range.
    fn for_stmt(&mut self) {
        let inclusive = self.pick(2) == 1;
        let count = self.upto(MAX_BOUND);
        // An inclusive range of `count` values ends at `start + count - 1`.
        let span = if inclusive {
            i128::from(count) - 1
        } else {
            i128::from(count)
        };
        let start = match self.pick(4) {
            0 => 0,
            1 => i128::from(self.int(-5, 5)),
            2 => i128::from(i64::MAX) - span.max(0),
            _ => i128::from(i64::MIN) - span.min(0),
        };
        let name = self.scope.fresh("v");
        let dots = if inclusive { "..=" } else { ".." };
        let label = self.label();
        self.w
            .text(&format!("for {name} in {start}{dots}{} ", start + span));
        let var = Var::new(
            name,
            Ty::Int(IntType::I64),
            false,
            0,
            0,
            self.cost.depth() + 1,
        );
        self.conditionally(|g| {
            g.cost.enter_loop(count);
            g.loop_body(label, "", Some(var));
            g.cost.exit_loop();
        });
    }

    /// `for v in [a, b, ...]` or `for v in [e; n]`, of at most `MAX_BOUND` elements.
    fn for_array(&mut self) {
        let element = self.bare_type();
        let name = self.scope.fresh("v");
        let label = self.label();
        self.w.text(&format!("for {name} in "));
        // The source has no expected type.
        let array = self.in_header(|g| {
            if g.pick(2) == 0 || element.shared() {
                g.array_literal(&element, MAX_SIZE, true)
            } else {
                g.fill(&Ty::Array(Box::new(element.clone())), MAX_SIZE, true)
            }
        });
        self.w.text(" ");
        // Each element holds at most what they all hold.
        let size = array.size - array.len;
        let var = Var::new(name, element, false, size, 0, self.cost.depth() + 1);
        self.conditionally(|g| {
            g.cost.enter_loop(array.len);
            g.loop_body(label, "", Some(var));
            g.cost.exit_loop();
        });
    }

    /// The body of a loop labeled `label`, if any: `first`, if any, then statements, which may
    /// `break` and `continue`, with `var` in scope.
    fn loop_body(
        &mut self,
        label: Option<String>,
        first: &str,
        var: impl IntoIterator<Item = Var>,
    ) {
        self.open_loop(label, None);
        self.scope.vars.extend(var);
        if !first.is_empty() {
            self.w.line();
            self.cost.statement();
            self.w.text(first);
        }
        self.stmts(true);
        self.close_loop();
    }

    /// Opens the body of a loop labeled `label`, if any, whose `break`s give `value`, if any.
    fn open_loop(&mut self, label: Option<String>, value: Option<Value>) {
        self.jumps.loops.push(Target {
            label,
            used: false,
            value,
            size: 0,
        });
        self.open_block();
    }

    /// Closes the innermost loop's body, and gives the most size its `break`s gave.
    fn close_loop(&mut self) -> u64 {
        self.close_block();
        let target = self
            .jumps
            .loops
            .pop()
            .expect("a loop's body should close as it opened");
        debug_assert!(
            target.label.is_none() || target.used,
            "a loop's body should name its loop label"
        );
        target.size
    }

    /// Whether the loop `at` has a loop label that no jump names yet.
    fn unused(&self, at: usize) -> bool {
        let target = &self.jumps.loops[at];
        target.label.is_some() && !target.used
    }

    /// `kind`, `break` or `continue`, of the loop `at`, naming its label if `named`; a `break`
    /// of a `loop` value gives a value.
    fn loop_jump(&mut self, kind: &str, at: usize, named: bool) {
        self.w.text(kind);
        let target = &mut self.jumps.loops[at];
        if named {
            target.used = true;
            let label = target
                .label
                .as_deref()
                .expect("a named loop should have a label");
            self.w.text(&format!(" {label}"));
        }
        // No jump in the value reaches this loop, so the value is out of it while it is written.
        if kind == "break"
            && let Some(value) = self.jumps.loops[at].value.take()
        {
            self.w.text(" ");
            // The two readings of `break x -1`, without the parentheses `expr` writes: a label
            // and the value `-1`, or, with no label, the value `x - 1`.
            let jumps = std::mem::take(&mut self.jumps);
            let size = if value.ty == Ty::Int(IntType::I64)
                && self.pick(3) == 2
                && (named || self.has_name(&Ty::Int(IntType::I64), 0))
            {
                if !named {
                    self.name(&Ty::Int(IntType::I64), 0);
                    self.w.text(" ");
                }
                self.w.text("-1");
                0
            } else {
                self.ctx.synth = value.synth;
                self.expr(&value.ty, value.max).size
            };
            self.jumps = jumps;
            let target = &mut self.jumps.loops[at];
            target.size = target.size.max(size);
            target.value = Some(value);
        }
    }

    /// `{ statements }`, which may end in a jump if `jump`.
    fn statement_block(&mut self, jump: bool) {
        self.open_block();
        self.stmts(jump);
        self.close_block();
    }

    /// `{ statements jump }`.
    fn jumping_block(&mut self) {
        self.open_block();
        self.stmts(false);
        self.w.line();
        self.jump();
        self.close_block();
    }

    /// `{ statements value }`: no jump leaves it.
    /// `synth` passes on to the value.
    pub(crate) fn value_block(&mut self, ty: &Ty, max: u64, synth: bool) -> Info {
        let jumps = std::mem::take(&mut self.jumps);
        self.open_block();
        self.stmts(false);
        self.w.line();
        self.ctx.synth = synth;
        let info = self.expr(ty, max);
        self.close_block();
        self.jumps = jumps;
        // A block in a constant does not fold (E0086).
        Info {
            pure: false,
            folds: false,
            ..info
        }
    }

    pub(crate) fn open_block(&mut self) {
        self.blocks += 1;
        self.w.open();
        self.w.open_block();
        self.scope.open();
    }

    pub(crate) fn close_block(&mut self) {
        self.scope.close();
        self.w.close_block();
        self.w.close();
        self.blocks -= 1;
    }

    /// A jump, the last statement of its block: `panic`, `todo`, `return`, `break` or
    /// `continue`.
    fn jump(&mut self) {
        self.cost.statement();
        let mut jumps = Vec::new();
        if self.jumps.ret {
            jumps.push("return");
        }
        if !self.jumps.loops.is_empty() {
            jumps.extend(["break", "continue"]);
        }
        // A panic ends the run, so it comes about once in 32 where another jump can.
        let jump = if jumps.is_empty() || self.pick(32) == 31 {
            ["panic", "todo"][self.pick(2)]
        } else {
            jumps[self.pick(jumps.len())]
        };
        match jump {
            "panic" => {
                let message = self.message();
                self.w.text(&format!("panic({message})"));
            }
            "todo" => {
                if self.pick(2) == 0 {
                    self.w.text("todo");
                } else {
                    let message = self.message();
                    self.w.text(&format!("todo({message})"));
                }
            }
            kind => self.jump_of(kind, false),
        }
    }

    /// Whether a `return`, a `break` or a `continue` can go here.
    pub(crate) fn can_jump(&self) -> bool {
        self.jumps.ret || !self.jumps.loops.is_empty()
    }

    /// A `return`, `break` or `continue`, as the right side of `??`: the jumps of `jump`, with no
    /// panic. Only where `can_jump`.
    pub(crate) fn jump_operand(&mut self) {
        let mut kinds = Vec::new();
        if self.jumps.ret {
            kinds.push("return");
        }
        if !self.jumps.loops.is_empty() {
            kinds.extend(["break", "continue"]);
        }
        let kind = kinds[self.pick(kinds.len())];
        self.jump_of(kind, true);
    }

    /// `return [value]`, or `break` or `continue` of the innermost loop or of one with a label.
    /// With `named`, a loop with a label is named where there is one.
    fn jump_of(&mut self, kind: &str, named: bool) {
        if kind == "return" {
            self.w.text("return");
            // A known panic site after it would not be reached (decision 3).
            self.ctx.returns |= self.scope.func.is_none();
            let func = self.scope.func.map(|f| &self.scope.funcs[f]);
            if let Some(func) = func.filter(|func| func.ret != Ty::Unit) {
                let (ty, max) = (func.ret.clone(), func.ret_size);
                self.w.text(" ");
                self.expr(&ty, max);
            }
            return;
        }
        // The innermost loop, plain, or a loop with a label, named.
        let labeled: Vec<usize> = (0..self.jumps.loops.len())
            .filter(|&at| self.jumps.loops[at].label.is_some())
            .collect();
        let pick = if named && !labeled.is_empty() {
            1 + self.pick(labeled.len())
        } else {
            self.pick(labeled.len() + 1)
        };
        match pick {
            0 => self.loop_jump(kind, self.jumps.loops.len() - 1, false),
            pick => self.loop_jump(kind, labeled[pick - 1], true),
        }
    }

    /// Writes a loop's header by `write`, where no jump goes (E0082).
    fn in_header<T>(&mut self, write: impl FnOnce(&mut Self) -> T) -> T {
        let jumps = std::mem::take(&mut self.jumps);
        let result = write(self);
        self.jumps = jumps;
        result
    }

    /// `let p = e else { ... }` of an optional `e`, with `p` a `let_pattern` or `mut` and a name,
    /// or of an enum value with `V(p, ...)` of a variant with fields, or `V(p, ...) | W(p, ...)`
    /// that binds one name in both parts. What `p` binds is in scope after it, with the values
    /// and sizes that `while let` and `match` give it, or those of a `let mut`. The block leaves:
    /// it ends in a jump or in an `if` whose branches do.
    fn let_else(&mut self) {
        let loops = self.cost.depth();
        let variants: Vec<(usize, usize)> = (self.scope.enums.iter().enumerate())
            .flat_map(|(id, e)| {
                (0..e.variants.len())
                    .filter(|&v| !e.variants[v].fields.is_empty())
                    .map(move |v| (id, v))
            })
            .collect();
        let mut binds = Vec::new();
        let mut local = None;
        let value = if !variants.is_empty() && self.pick(2) == 1 {
            if let Some((ty, pattern, bind)) = self.alternative() {
                self.w.text(&format!("let {pattern} = "));
                binds.push(bind);
                self.expr(&ty, MAX_SIZE)
            } else {
                let (id, v) = variants[self.pick(variants.len())];
                let ty = self.scope.enum_ty(id);
                let (pattern, _) = self.variant_pattern(&ty, v, Some(&mut binds), 0);
                self.w.text(&format!("let {pattern} = "));
                self.expr(&ty, MAX_SIZE)
            }
        } else {
            let payload = match self.bare_type() {
                Ty::Optional(payload) => *payload,
                ty => ty,
            };
            // Only a bare name takes `mut`, and a mutable array needs `array_let`.
            if !matches!(payload, Ty::Array(_)) && self.pick(2) == 1 {
                let name = self.scope.fresh("v");
                self.w.text(&format!("let mut {name} = "));
                let sizes = self.local_sizes(&payload, true);
                self.ctx.synth = true;
                let value = self.expr(&Ty::Optional(Box::new(payload.clone())), sizes.0);
                local = Some(Self::sized_var(name, payload, true, sizes, loops));
                value
            } else {
                let (pattern, name) = self.let_pattern(&payload, false);
                self.w.text(&format!("let {pattern} = "));
                self.ctx.synth = true;
                let value = self.expr(&Ty::Optional(Box::new(payload.clone())), MAX_SIZE);
                binds.extend(name.map(|name| (name, payload)));
                value
            }
        };
        self.w.text(" else ");
        self.conditionally(Self::leaving_block);
        for (name, ty) in binds {
            let size = ty.within(value.size);
            self.scope
                .vars
                .push(Var::new(name, ty, false, size, 0, loops));
        }
        self.scope.vars.extend(local);
    }

    /// `{ statements leave }`: `leave` is a jump, or an `if` whose every branch jumps.
    fn leaving_block(&mut self) {
        self.open_block();
        self.stmts(false);
        self.w.line();
        match self.pick(16) {
            0..=3 if self.blocks < MAX_BLOCKS => {
                self.cost.statement();
                self.if_stmt(true);
            }
            // Now and then a panic, which `jump` seldom writes where a jump can go.
            4 => {
                self.cost.statement();
                let message = self.message();
                self.w.text(&format!("panic({message})"));
            }
            _ => self.jump(),
        }
        self.close_block();
    }
}

/// A place a `push` may append to (`Gen::push_targets`). It is a local, an element of one, a
/// local that holds an optional array, or a `mut` field of the class object a local holds, or of
/// the object a local holds an optional of, as its local, class and field. A field may be an
/// optional array.
#[derive(Clone, Copy)]
pub(crate) enum Push {
    Local(usize),
    Element(usize),
    /// An element of an array of optional arrays, which `?.` pushes to.
    OptionalElement(usize),
    /// A local that holds an optional array, which `?.` pushes to.
    Optional(usize),
    Field(usize, usize, usize),
    /// A field of the object that a local holds an optional of, which `?.` pushes through.
    Through(usize, usize, usize),
}

/// The compound assignments of a number but `*=`.
const OPS: &[&str] = &[" += ", " -= ", " /= ", " %= "];

/// The size that `push` may add to a mutable array (`Var::grow`), at each run of each loop.
pub(crate) const GROW: u64 = 64;

/// The sizes a mutable `string` or optional may have, and the room of a `string`.
const SIZES: [u64; 4] = [0, 16, 64, MAX_SIZE / 2];

/// Whether `var` can take a plain assignment: an array's elements take them instead.
fn assignable(var: &Var) -> bool {
    var.assignable && !matches!(var.ty, Ty::Array(_))
}

/// Whether `var` is a mutable array with an element to assign to.
fn has_elements(var: &Var) -> bool {
    var.assignable && matches!(var.ty, Ty::Array(_)) && var.len > 0
}

/// Whether a compound assignment can target a value of `ty`, or the elements of an array of
/// it: a number, or a `string`.
fn compoundable(ty: &Ty) -> bool {
    match ty {
        Ty::Array(element) => matches!(**element, Ty::Int(_) | Ty::Float(_) | Ty::String),
        _ => matches!(ty, Ty::Int(_) | Ty::Float(_) | Ty::String),
    }
}

/// A `let mut` a loop counts with, which the body never assigns.
fn counter_var(name: String, ty: Ty, size: u64, loops: usize) -> Var {
    Var {
        mutable: true,
        ..Var::new(name, ty, false, size, 0, loops)
    }
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use super::{Gen, Target};

    /// Two labeled loops are open, so the choice has a pick above 1: a mistake in the index of
    /// the pick leaves the jump plain, or names the wrong loop.
    #[test]
    fn jump_of_should_name_an_open_label_when_asked_to_name_one() {
        for kind in ["break", "continue"] {
            let mut named = std::collections::BTreeSet::new();
            for byte in 0..=255_u8 {
                let bytes = [byte; 4];
                let mut g = Gen::new(&bytes);
                g.jumps.loops = ["outer", "inner"]
                    .map(|label| Target {
                        label: Some(label.to_string()),
                        used: false,
                        value: None,
                        size: 0,
                    })
                    .into();
                g.jump_of(kind, true);
                let text = g.w.out.program;
                assert!(
                    text == format!("{kind} outer") || text == format!("{kind} inner"),
                    "byte {byte}: {text}"
                );
                named.insert(text);
            }
            assert_eq!(named.len(), 2, "{kind}: each open label should be named");
        }
    }

    /// A struct holding a class is not top-level `Ty::Class`, so `!payload.shared()` passes
    /// while `contains_class` is true.
    #[test]
    fn pick_open_use_should_skip_write_element_when_element_holds_a_class() {
        use super::super::scope::{Struct, Ty};
        use super::OpenUse;

        let ty = Ty::Array(Box::new(Ty::Optional(Box::new(Ty::structure(0, 1)))));
        for byte in 0..=255_u8 {
            let bytes = [byte; 8];
            let mut g = Gen::new(&bytes);
            g.scope.structs.push(Struct {
                fields: Vec::new(),
                size: 1,
                applied: None,
                inferable: false,
                has_class: true,
                cycle: None,
            });
            assert!(
                !matches!(g.pick_open_use(&ty), OpenUse::WriteElement),
                "byte {byte} picked WriteElement for a class-holding struct element"
            );
        }
    }
}
