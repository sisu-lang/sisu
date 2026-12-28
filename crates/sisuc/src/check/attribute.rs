//! Attributes: one table defines every attribute, its allowed declarations, its arguments and
//! its conflicts. Each declaration runs `Checker::attributes` once and keeps the facts it needs.

use super::extend::holder_of;
use super::names::{ConstantId, ItemId, Resolved};
use super::unused_names::Owner;
use super::{Checker, Holder, SelfType, Source};
use crate::ast::{self, AttrValue, Attribute};
use crate::diagnostic::{AttributeArgumentKind, DiagnosticKind, UnknownAttributeHelp, closest};
use crate::source::Span;
use crate::symbol::Symbol;
use crate::tir::{self, Inlining, TypeKind};

/// A declaration kind that an attribute may sit on, or be refused on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Target {
    Function,
    Method,
    Struct,
    Enum,
    Const,
    Interface,
    Requirement,
    Alias,
    Field,
    Variant,
    AssocType,
    Choice,
    Extend,
    Class,
    ClassMethod,
    ClassField,
}

impl Target {
    /// The declaration kind as a diagnostic names it.
    pub(super) fn name(self) -> &'static str {
        match self {
            Target::Function => "a function",
            Target::Method => "a method",
            Target::Struct => "a struct",
            Target::Enum => "an enum",
            Target::Const => "a constant",
            Target::Interface => "an interface",
            Target::Requirement => "a method requirement",
            Target::Alias => "a type alias",
            Target::Field => "a field",
            Target::Variant => "a variant",
            Target::AssocType => "an associated type",
            Target::Choice => "a choice",
            Target::Extend => "an `extend` block",
            Target::Class => "a class",
            Target::ClassMethod => "a method of a class",
            Target::ClassField => "a field of a class",
        }
    }

    fn bare_name(self) -> &'static str {
        let name = self.name();
        name.strip_prefix("an ")
            .or_else(|| name.strip_prefix("a "))
            .unwrap_or(name)
    }

    fn is_class(self) -> bool {
        matches!(
            self,
            Target::Class | Target::ClassMethod | Target::ClassField
        )
    }
}

/// The kind of literal an attribute parameter takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ArgKind {
    Str,
    Int,
    #[expect(dead_code, reason = "no attribute takes a bool argument yet")]
    Bool,
}

impl ArgKind {
    fn name(self) -> &'static str {
        match self {
            ArgKind::Str => "a string",
            ArgKind::Int => "an integer",
            ArgKind::Bool => "a bool",
        }
    }
}

/// One parameter of an attribute.
pub(super) struct Param {
    pub(super) label: &'static str,
    pub(super) kind: ArgKind,
    pub(super) required: bool,
}

/// One row of `ATTRIBUTES`.
pub(super) struct AttributeDef {
    pub(super) name: &'static str,
    pub(super) targets: &'static [Target],
    pub(super) params: &'static [Param],
    pub(super) conflicts: &'static [&'static str],
}

/// Every attribute the compiler defines. Unknown-attribute help, near-miss candidates and target
/// help are all built from this table.
pub(super) static ATTRIBUTES: [AttributeDef; 4] = [
    AttributeDef {
        name: "inline",
        targets: &[Target::Function, Target::Method],
        params: &[],
        conflicts: &["noinline"],
    },
    AttributeDef {
        name: "noinline",
        targets: &[Target::Function, Target::Method],
        params: &[],
        conflicts: &["inline"],
    },
    AttributeDef {
        name: "deprecated",
        targets: &[
            Target::Function,
            Target::Method,
            Target::Struct,
            Target::Enum,
            Target::Const,
            Target::Interface,
            Target::Requirement,
            Target::Alias,
        ],
        params: &[Param {
            label: "reason",
            kind: ArgKind::Str,
            required: true,
        }],
        conflicts: &[],
    },
    AttributeDef {
        name: "test",
        targets: &[Target::Function],
        params: &[
            Param {
                label: "timeout",
                kind: ArgKind::Int,
                required: false,
            },
            Param {
                label: "panic",
                kind: ArgKind::Str,
                required: false,
            },
            Param {
                label: "skip",
                kind: ArgKind::Str,
                required: false,
            },
        ],
        conflicts: &[],
    },
];

/// The reason and attribute span of a valid `@deprecated` marker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Deprecation {
    pub(super) reason: Box<str>,
    pub(super) attr: Span,
}

/// A declaration that may carry `@deprecated`.
#[derive(Clone, Copy)]
pub(super) enum DeprecatedDecl {
    Func(tir::FuncId),
    Struct(tir::StructId),
    Enum(tir::EnumId),
    Const(ConstantId, Symbol),
    Interface(tir::InterfaceId),
    Requirement(tir::InterfaceId, usize),
    Alias(usize),
}

/// What the checker extracts from a declaration's attribute list.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Facts {
    pub(super) inlining: Inlining,
    pub(super) deprecated: Option<Deprecation>,
    pub(super) test: Option<tir::TestAttr>,
}

fn can_fix_missing_label(only: Option<&Param>, arg_count: usize, value: &AttrValue) -> bool {
    only.is_some_and(|param| {
        arg_count == 1
            && value_matches_kind(value, param.kind)
            && !(param.label == "reason"
                && matches!(value, AttrValue::Str(s) if string_problem(param.label, s).is_some()))
    })
}

/// The argument error for an invalid single-line attribute string, if any.
fn string_problem(label: &'static str, text: &str) -> Option<AttributeArgumentKind> {
    if text.trim().is_empty() {
        Some(AttributeArgumentKind::EmptyString { label })
    } else if text.contains(['\n', '\r', '\u{2028}', '\u{2029}']) {
        Some(AttributeArgumentKind::LineBreakInString { label })
    } else if text.chars().any(char::is_control) {
        Some(AttributeArgumentKind::ControlCharInString { label })
    } else {
        None
    }
}

/// Formats the allowed declaration kinds for an attribute's help message.
fn allowed_targets(targets: &[Target]) -> Vec<String> {
    let has_requirement = targets.contains(&Target::Requirement);
    targets
        .iter()
        .map(|&target| match target {
            Target::Method if !has_requirement => "a method with a body".to_string(),
            other => other.name().to_string(),
        })
        .collect()
}

/// Joins `attr.path` with `.` and returns its span.
fn attribute_path(attr: &Attribute) -> (String, Span) {
    let first = &attr.path[0];
    let last = attr
        .path
        .last()
        .expect("a parsed attribute should hold at least one name segment");
    let span = first.span.to(last.span);
    if attr.path.len() == 1 {
        return (first.name.to_string(), span);
    }
    let name = attr
        .path
        .iter()
        .map(|seg| seg.name.as_str())
        .collect::<Vec<_>>()
        .join(".");
    (name, span)
}

/// Finds the table row matching a single-segment attribute name.
fn find_attribute(attr: &Attribute) -> Option<usize> {
    if attr.path.len() != 1 {
        return None;
    }
    let name = attr.path[0].name.as_str();
    ATTRIBUTES.iter().position(|def| def.name == name)
}

/// Whether two attributes of the same table row have identical labels and values.
fn same_attribute(a: &Attribute, b: &Attribute) -> bool {
    a.parens.is_some() == b.parens.is_some()
        && a.args.len() == b.args.len()
        && a.args.iter().zip(&b.args).all(|(x, y)| {
            x.label.as_ref().map(|l| l.name) == y.label.as_ref().map(|l| l.name)
                && same_value(&x.value, &y.value)
        })
}

fn same_value(a: &AttrValue, b: &AttrValue) -> bool {
    match (a, b) {
        (AttrValue::Str(x), AttrValue::Str(y)) => x == y,
        (AttrValue::Int(x), AttrValue::Int(y)) => x == y,
        (AttrValue::Bool(x), AttrValue::Bool(y)) => x == y,
        (AttrValue::Word(x), AttrValue::Word(y)) => x.name == y.name,
        _ => false,
    }
}

fn value_matches_kind(value: &AttrValue, kind: ArgKind) -> bool {
    matches!(
        (value, kind),
        (AttrValue::Str(_), ArgKind::Str)
            | (AttrValue::Int(_), ArgKind::Int)
            | (AttrValue::Bool(_), ArgKind::Bool)
    )
}

fn value_kind_name(value: &AttrValue) -> &'static str {
    match value {
        AttrValue::Str(_) => "a string",
        AttrValue::Int(_) => "an integer",
        AttrValue::Bool(_) => "a bool",
        AttrValue::Word(_) => "a name",
    }
}

/// Counts leading spaces and tabs in `text`.
fn leading_horizontal(text: &str) -> usize {
    text.bytes()
        .take_while(|&b| matches!(b, b' ' | b'\t'))
        .count()
}

/// The byte span deleted to remove a duplicate attribute cleanly, or `None` in the prelude.
fn duplicate_removal_span(attr: Span, source: Source<'_>) -> Option<Span> {
    if attr.in_prelude() {
        return None;
    }
    let src = source.user;
    let after = src.rest(attr.end());
    let gap = leading_horizontal(after);
    let at = attr.end() + gap;
    let rest = src.rest(at);
    if rest.starts_with(';') {
        let after_semi = at + 1;
        let trail = leading_horizontal(src.rest(after_semi));
        return Some(Span::new(attr.start(), after_semi + trail));
    }
    if rest.starts_with('\n') || rest.starts_with("\r\n") {
        let nl = if rest.starts_with("\r\n") { 2 } else { 1 };
        let next_line = at + nl;
        // Delete the whole line when only horizontal space precedes the attribute.
        let line_start = match source.breaks.partition_point(|&b| b < attr.start()) {
            0 => src.start(),
            i => source.breaks[i - 1] + 1,
        };
        let before = src.slice(line_start..attr.start());
        if before.bytes().all(|b| matches!(b, b' ' | b'\t')) {
            return Some(Span::new(line_start, next_line));
        }
        let next_rest = src.rest(next_line);
        let indent = leading_horizontal(next_rest);
        let end = if next_rest[indent..].starts_with("//") {
            next_line
        } else {
            next_line + indent
        };
        return Some(Span::new(attr.start(), end));
    }
    Some(attr)
}

impl Checker<'_> {
    /// Checks `attrs` placed on `target` (named `decl`) against `ATTRIBUTES` in the spec's order:
    /// unknown and disallowed, duplicates, conflicts, then arguments.
    pub(super) fn attributes(
        &mut self,
        attrs: &[Attribute],
        target: Target,
        decl: &ast::Ident,
    ) -> Facts {
        if attrs.is_empty() {
            return Facts::default();
        }
        let mut first: [Option<usize>; ATTRIBUTES.len()] = [None; ATTRIBUTES.len()];
        let mut kept: Vec<(usize, usize)> = Vec::new();
        for (idx, attr) in attrs.iter().enumerate() {
            let Some(def_idx) = find_attribute(attr) else {
                let (name, path_span) = attribute_path(attr);
                let help = if attr.path.len() > 1 {
                    UnknownAttributeHelp::Dotted
                } else if let Some(similar) = closest(&name, ATTRIBUTES.iter().map(|d| d.name)) {
                    UnknownAttributeHelp::Similar(similar)
                } else {
                    let names: Vec<String> =
                        ATTRIBUTES.iter().map(|d| d.name.to_string()).collect();
                    UnknownAttributeHelp::List(names)
                };
                self.error(DiagnosticKind::UnknownAttribute {
                    name,
                    at: path_span,
                    help,
                });
                continue;
            };
            let def = &ATTRIBUTES[def_idx];
            if !def.targets.contains(&target) {
                let allowed = (!target.is_class()).then(|| allowed_targets(def.targets));
                self.error(DiagnosticKind::AttributeNotAllowed {
                    attr: def.name,
                    target: target.name(),
                    bare_target: target.bare_name(),
                    at: attr.span,
                    decl: decl.span,
                    allowed,
                });
                continue;
            }
            if let Some(prev_idx) = first[def_idx] {
                let prev = &attrs[prev_idx];
                let remove = same_attribute(prev, attr)
                    .then(|| duplicate_removal_span(attr.span, self.source))
                    .flatten();
                self.error(DiagnosticKind::AttributeTwice {
                    attr: def.name,
                    decl: decl.name.to_string(),
                    at: attr.span,
                    first: prev.span,
                    remove,
                });
                continue;
            }
            first[def_idx] = Some(idx);
            kept.push((idx, def_idx));
        }
        // Step 3: drop both sides of any conflict among surviving attributes.
        let mut dropped = [false; ATTRIBUTES.len()];
        for &(attr_idx, def_idx) in &kept {
            if dropped[def_idx] {
                continue;
            }
            let def = &ATTRIBUTES[def_idx];
            let conflict = kept.iter().map(|&(_, other)| other).find(|&other| {
                other != def_idx
                    && !dropped[other]
                    && first[other].is_some_and(|i| i < attr_idx)
                    && (def.conflicts.contains(&ATTRIBUTES[other].name)
                        || ATTRIBUTES[other].conflicts.contains(&def.name))
            });
            if let Some(other) = conflict {
                dropped[def_idx] = true;
                dropped[other] = true;
                let first_idx = first[other]
                    .expect("a conflicting earlier attribute should have a recorded index");
                self.error(DiagnosticKind::AttributeConflict {
                    first_name: ATTRIBUTES[other].name,
                    second_name: def.name,
                    decl: decl.name.to_string(),
                    at: attrs[attr_idx].span,
                    first: attrs[first_idx].span,
                });
            }
        }
        // Step 4: check arguments of surviving attributes and record facts.
        let mut facts = Facts::default();
        for &(attr_idx, def_idx) in &kept {
            if dropped[def_idx] {
                continue;
            }
            let attr = &attrs[attr_idx];
            let def = &ATTRIBUTES[def_idx];
            self.check_attribute_args(attr, def, &mut facts);
        }
        facts
    }

    #[expect(
        clippy::too_many_lines,
        reason = "checks labels, kinds, ranges, and records attribute facts in one pass"
    )]
    fn check_attribute_args(&mut self, attr: &Attribute, def: &AttributeDef, facts: &mut Facts) {
        if def.params.is_empty() {
            self.check_no_args(attr, def, facts);
            return;
        }
        let mut seen: Vec<Option<Span>> = vec![None; def.params.len()];
        let mut values: Vec<Option<&AttrValue>> = vec![None; def.params.len()];
        let mut any_error = false;
        for arg in &attr.args {
            let Some(label) = &arg.label else {
                any_error = true;
                let only = (def.params.len() == 1).then_some(&def.params[0]);
                let fix = can_fix_missing_label(only, attr.args.len(), &arg.value);
                self.error(DiagnosticKind::AttributeArgument {
                    at: arg.span,
                    kind: AttributeArgumentKind::MissingLabel {
                        only_label: only.map(|p| p.label),
                        fix,
                    },
                });
                continue;
            };
            let Some(param_idx) = def
                .params
                .iter()
                .position(|p| p.label == label.name.as_str())
            else {
                any_error = true;
                let similar = closest(label.name.as_str(), def.params.iter().map(|p| p.label));
                self.error(DiagnosticKind::AttributeArgument {
                    at: label.span,
                    kind: AttributeArgumentKind::UnknownLabel {
                        attr: def.name,
                        label: label.name.to_string(),
                        similar,
                    },
                });
                continue;
            };
            let param = &def.params[param_idx];
            if let Some(first_span) = seen[param_idx] {
                any_error = true;
                self.error(DiagnosticKind::AttributeArgument {
                    at: arg.span,
                    kind: AttributeArgumentKind::LabelTwice {
                        label: param.label,
                        first: first_span,
                    },
                });
                continue;
            }
            seen[param_idx] = Some(arg.span);
            let val_span = arg.value_span;
            if !value_matches_kind(&arg.value, param.kind) {
                any_error = true;
                self.error(DiagnosticKind::AttributeArgument {
                    at: val_span,
                    kind: AttributeArgumentKind::WrongKind {
                        label: param.label,
                        expected: param.kind.name(),
                        found: value_kind_name(&arg.value),
                    },
                });
                continue;
            }
            if let AttrValue::Str(text) = &arg.value
                && matches!(param.label, "reason" | "panic" | "skip")
                && let Some(kind) = string_problem(param.label, text)
            {
                any_error = true;
                self.error(DiagnosticKind::AttributeArgument { at: val_span, kind });
                continue;
            }
            if param.label == "timeout"
                && let AttrValue::Int(secs) = arg.value
                && !u32::try_from(secs).is_ok_and(|n| n >= 1)
            {
                any_error = true;
                self.error(DiagnosticKind::AttributeArgument {
                    at: val_span,
                    kind: AttributeArgumentKind::IntOutOfRange {
                        label: param.label,
                        min: 1,
                        max: u64::from(u32::MAX),
                    },
                });
                continue;
            }
            values[param_idx] = Some(&arg.value);
        }
        // Empty `()` was already reported by the parser; wait for other argument errors too.
        if !any_error && (attr.parens.is_none() || !attr.args.is_empty()) {
            for (param_idx, param) in def.params.iter().enumerate() {
                if param.required && seen[param_idx].is_none() {
                    self.error(DiagnosticKind::AttributeArgument {
                        at: attr.span,
                        kind: AttributeArgumentKind::MissingReason {
                            attr: def.name,
                            label: param.label,
                        },
                    });
                }
            }
        }
        if !any_error {
            if let Some(param_idx) = def.params.iter().position(|p| p.label == "reason")
                && let Some(AttrValue::Str(reason)) = values[param_idx]
            {
                facts.deprecated = Some(Deprecation {
                    reason: reason.as_str().into(),
                    attr: attr.span,
                });
            }
            if def.name == "test" {
                let timeout_secs = def
                    .params
                    .iter()
                    .position(|p| p.label == "timeout")
                    .and_then(|i| match values[i] {
                        Some(AttrValue::Int(n)) => u32::try_from(*n).ok(),
                        _ => None,
                    });
                let str_arg = |label: &str| {
                    def.params
                        .iter()
                        .position(|p| p.label == label)
                        .and_then(|i| match values[i] {
                            Some(AttrValue::Str(s)) => Some(s.as_str().into()),
                            _ => None,
                        })
                };
                facts.test = Some(tir::TestAttr {
                    attr: attr.span,
                    timeout_secs,
                    panic: str_arg("panic"),
                    skip: str_arg("skip"),
                });
            }
        }
    }

    fn check_no_args(&mut self, attr: &Attribute, def: &AttributeDef, facts: &mut Facts) {
        if let Some(parens) = attr.parens
            && !attr.args.is_empty()
        {
            self.error(DiagnosticKind::AttributeArgument {
                at: parens,
                kind: AttributeArgumentKind::TakesNoArguments { attr: def.name },
            });
            return;
        }
        match def.name {
            "inline" => facts.inlining = Inlining::Always,
            "noinline" => facts.inlining = Inlining::Never,
            _ => {}
        }
    }

    /// Warns at `at` if `resolved` is a deprecated declaration.
    pub(super) fn deprecated_item(&mut self, at: Span, resolved: Resolved) {
        let decl = match resolved {
            Resolved::Item(ItemId::Struct(id)) => DeprecatedDecl::Struct(id),
            Resolved::Item(ItemId::Enum(id)) => DeprecatedDecl::Enum(id),
            Resolved::Item(ItemId::Interface(id)) => DeprecatedDecl::Interface(id),
            Resolved::Item(ItemId::Alias(id)) => DeprecatedDecl::Alias(id),
            _ => return,
        };
        self.deprecated_use(at, decl);
    }

    /// Warns at `at` when `decl` is deprecated, unless the use sits in the prelude or inside
    /// `decl` itself.
    pub(super) fn deprecated_use(&mut self, at: Span, decl: DeprecatedDecl) {
        if at.in_prelude() {
            return;
        }
        let Some((kind, name, dep)) = self.deprecated_info(at, decl) else {
            return;
        };
        self.diagnostics.warn(DiagnosticKind::Deprecated {
            kind,
            name,
            reason: dep.reason,
            at,
            attr: dep.attr,
        });
    }

    fn deprecated_info(
        &self,
        at: Span,
        decl: DeprecatedDecl,
    ) -> Option<(&'static str, String, Deprecation)> {
        let (kind, name, dep) = match decl {
            DeprecatedDecl::Func(id) => {
                let sig = &self.signatures[id.0];
                let dep = sig.facts.deprecated.as_ref()?;
                if self.body.owner == Some(Owner::Func(id)) {
                    return None;
                }
                let kind = if sig.self_span.is_some() {
                    "method"
                } else {
                    "function"
                };
                (kind, sig.name.clone(), dep)
            }
            DeprecatedDecl::Struct(id) => {
                let info = &self.structs[id.0];
                let dep = info.deprecated.as_ref()?;
                if self.extend_head == Some(at.start())
                    || self.body.self_type.known().and_then(holder_of) == Some(Holder::Struct(id))
                {
                    return None;
                }
                ("struct", info.name.name.to_string(), dep)
            }
            DeprecatedDecl::Enum(id) => {
                let info = &self.enums[id.0];
                let dep = info.deprecated.as_ref()?;
                if self.extend_head == Some(at.start())
                    || self.body.self_type.known().and_then(holder_of) == Some(Holder::Enum(id))
                {
                    return None;
                }
                ("enum", info.name.name.to_string(), dep)
            }
            DeprecatedDecl::Const(id, name) => {
                let dep = self.const_infos[id.0].deprecated.as_ref()?;
                ("constant", name.to_string(), dep)
            }
            DeprecatedDecl::Interface(id) => {
                let info = &self.interfaces[id.0];
                let dep = info.deprecated.as_ref()?;
                if self.in_self_interface(id) {
                    return None;
                }
                ("interface", info.name.name.to_string(), dep)
            }
            DeprecatedDecl::Requirement(id, method) => {
                let info = &self.interfaces[id.0];
                let req = &info.requirements[method];
                let dep = req.deprecated.as_ref()?;
                (
                    "method requirement",
                    format!("{}.{}", info.name.name, req.name.name),
                    dep,
                )
            }
            DeprecatedDecl::Alias(id) => {
                let info = &self.aliases.infos[id];
                let dep = info.deprecated.as_ref()?;
                if self.aliases.resolving == Some(id) {
                    return None;
                }
                ("type alias", info.name.name.to_string(), dep)
            }
        };
        Some((kind, name, dep.clone()))
    }

    fn in_self_interface(&self, id: tir::InterfaceId) -> bool {
        matches!(self.body.self_type, SelfType::Known(ty) if matches!(ty.kind(), TypeKind::Param(_, 0)))
            && self
                .body
                .bounds
                .first()
                .and_then(|b| b.list.first())
                .is_some_and(|b| b.interface == id)
    }
}
