use super::layout::LAYOUT_STEPS;
use super::*;
use crate::check::check_alone;
use crate::mir::tests::{assert_near_linear, assert_near_linear_for};
use crate::parser::parse_ok;
use crate::payload_limit;
use crate::tir::BinaryOp;
use inkwell::GlobalVisibility;
use inkwell::types::BasicMetadataTypeEnum;
use inkwell::values::{AnyValue, CallSiteValue, InstructionOpcode, InstructionValue, Operand};
use std::panic::{self, AssertUnwindSafe};

/// Lexes, parses, checks (no errors allowed), builds the mir of and compiles `src`, then
/// verifies the module.
fn compiled<'ctx>(context: &'ctx Context, src: &str) -> Module<'ctx> {
    compiled_with(context, src, false)
}

/// `compiled`, with the RC checks if `rc_checks`.
fn compiled_with<'ctx>(context: &'ctx Context, src: &str, rc_checks: bool) -> Module<'ctx> {
    compiled_from(context, src, rc_checks, |_| {})
}

/// `compiled_with`, after `edit` changes the mir that `build` gives: a test uses it to put in
/// mir that lowering cannot produce.
fn compiled_from<'ctx>(
    context: &'ctx Context,
    src: &str,
    rc_checks: bool,
    edit: impl FnOnce(&mut mir::Program),
) -> Module<'ctx> {
    compiled_over(
        context,
        crate::front_end::PRELUDE_SOURCE,
        src,
        rc_checks,
        edit,
    )
}

/// `compiled_from` over the prelude `prelude`, which the program may call.
fn compiled_over<'ctx>(
    context: &'ctx Context,
    prelude: &str,
    src: &str,
    rc_checks: bool,
    edit: impl FnOnce(&mut mir::Program),
) -> Module<'ctx> {
    compiled_over_at(context, prelude, src, OptLevel::O0, rc_checks, edit)
}

/// `compiled`, for a build at `level`. The module is not optimized.
fn compiled_at<'ctx>(context: &'ctx Context, src: &str, level: OptLevel) -> Module<'ctx> {
    let prelude = crate::front_end::PRELUDE_SOURCE;
    compiled_over_at(context, prelude, src, level, false, |_| {})
}

/// `compiled_over`, for a build at `level`.
fn compiled_over_at<'ctx>(
    context: &'ctx Context,
    prelude: &str,
    src: &str,
    level: OptLevel,
    rc_checks: bool,
    edit: impl FnOnce(&mut mir::Program),
) -> Module<'ctx> {
    let program = parse_ok(src);
    let (program, diagnostics) = crate::check::check(
        &program,
        &crate::front_end::prelude_program(prelude),
        src,
        &[],
    );
    let program = program.unwrap_or_else(|| panic!("{diagnostics:?}"));
    let program = crate::mono::instantiate(program).unwrap_or_else(|found| panic!("{found:?}"));
    let mut mir = mir::build(&program);
    edit(&mut mir);
    let machine = target_machine(level).expect("the host is a target");
    let module = compile(
        context,
        &program,
        &mir,
        "test.sisu",
        src,
        &machine,
        level,
        rc_checks,
    );
    if let Err(e) = module.verify() {
        panic!("{e}\n{}", module.print_to_string());
    }
    module
}

/// A program of enums for `payload_bound_should_cover_the_llvm_layout_of_each_enum`.
/// Covers scalars, strings, arrays, structs, optionals, nested enums, recursive enums, generic
/// enums, and `Result`.
const ENUM_LAYOUTS: &str = "struct Node {
    v: i64
}

enum Scalars {
    A(u8, i64, f64, bool, char)
    B(string, [i64], Node)
    C(u8?, i64?, string?, char?, bool?)
    D(i64??, [u8]?, Node?)
    E
}

enum Mixed {
    Leaf(Scalars, u8)
    Two(Scalars, Scalars?)
    Lone(Inner, u8)
}

enum Inner {
    P(Scalars?)
}

enum List {
    Nil
    Cons(i64, List)
}

enum Tree {
    Leaf
    Node(Tree, u8, Tree, f64?)
}

enum Shaped {
    No
    Has(string)
}

enum Pair<T> {
    End
    Both(T, T)
}

enum Wrap<T> {
    W(Pair<T>, u8)
}

enum Tags {
    A
    B(u8)
}

extend Mixed: Error {}

fn main() {
    let s = Scalars.E
    let m = Mixed.Leaf(s, 1)
    let i = Inner.P(None)
    let l = List.Cons(1, List.Nil)
    let t = Tree.Node(Tree.Leaf, 1, Tree.Leaf, None)
    let sh = Shaped.No
    let w: Wrap<Pair<u8>> = Wrap.W(Pair.End, 1)
    let r: Result<Scalars, string> = Result.Ok(s)
    let r2: Result<u8, Mixed> = Result.Err(m)
    let o: Option<Tags> = None
    print(i)
    print(l)
    print(t)
    print(sh)
    print(w)
    print(r)
    print(r2)
    print(o)
}
";

/// 300 variants, so that the tag is two bytes.
const MANY_VARIANTS: &str = "enum Many {
    V0
    V1
    V2
    V3
    V4
    V5
    V6
    V7
    V8
    V9
    V10
    V11
    V12
    V13
    V14
    V15
    V16
    V17
    V18
    V19
    V20
    V21
    V22
    V23
    V24
    V25
    V26
    V27
    V28
    V29
    V30
    V31
    V32
    V33
    V34
    V35
    V36
    V37
    V38
    V39
    V40
    V41
    V42
    V43
    V44
    V45
    V46
    V47
    V48
    V49
    V50
    V51
    V52
    V53
    V54
    V55
    V56
    V57
    V58
    V59
    V60
    V61
    V62
    V63
    V64
    V65
    V66
    V67
    V68
    V69
    V70
    V71
    V72
    V73
    V74
    V75
    V76
    V77
    V78
    V79
    V80
    V81
    V82
    V83
    V84
    V85
    V86
    V87
    V88
    V89
    V90
    V91
    V92
    V93
    V94
    V95
    V96
    V97
    V98
    V99
    V100
    V101
    V102
    V103
    V104
    V105
    V106
    V107
    V108
    V109
    V110
    V111
    V112
    V113
    V114
    V115
    V116
    V117
    V118
    V119
    V120
    V121
    V122
    V123
    V124
    V125
    V126
    V127
    V128
    V129
    V130
    V131
    V132
    V133
    V134
    V135
    V136
    V137
    V138
    V139
    V140
    V141
    V142
    V143
    V144
    V145
    V146
    V147
    V148
    V149
    V150
    V151
    V152
    V153
    V154
    V155
    V156
    V157
    V158
    V159
    V160
    V161
    V162
    V163
    V164
    V165
    V166
    V167
    V168
    V169
    V170
    V171
    V172
    V173
    V174
    V175
    V176
    V177
    V178
    V179
    V180
    V181
    V182
    V183
    V184
    V185
    V186
    V187
    V188
    V189
    V190
    V191
    V192
    V193
    V194
    V195
    V196
    V197
    V198
    V199
    V200
    V201
    V202
    V203
    V204
    V205
    V206
    V207
    V208
    V209
    V210
    V211
    V212
    V213
    V214
    V215
    V216
    V217
    V218
    V219
    V220
    V221
    V222
    V223
    V224
    V225
    V226
    V227
    V228
    V229
    V230
    V231
    V232
    V233
    V234
    V235
    V236
    V237
    V238
    V239
    V240
    V241
    V242
    V243
    V244
    V245
    V246
    V247
    V248
    V249
    V250
    V251
    V252
    V253
    V254
    V255
    V256
    V257
    V258
    V259
    V260
    V261
    V262
    V263
    V264
    V265
    V266
    V267
    V268
    V269
    V270
    V271
    V272
    V273
    V274
    V275
    V276
    V277
    V278
    V279
    V280
    V281
    V282
    V283
    V284
    V285
    V286
    V287
    V288
    V289
    V290
    V291
    V292
    V293
    V294
    V295
    V296
    V297
    V298
    V299
}

fn main() {
    print(Many.V0)
}
";

/// The name of an enum, its bound, and its largest payload, value size and alignment in LLVM.
type Compared = (String, payload_limit::Measured, Option<(u64, u64, u64)>);

/// Compiles `src` and returns one entry for each enum of the program that
/// `payload_limit::measure` bounds: the name of the enum, its bound, and the size of its largest
/// variant with its value size and alignment in LLVM. The sizes are `None` for an `Option`-shaped
/// enum, which has no struct of its own. An enum with no field has no struct either. It is its
/// tag integer, which gives its size and alignment.
fn enum_layouts(src: &str) -> Vec<Compared> {
    let context = Context::create();
    let parsed = parse_ok(src);
    let prelude = crate::front_end::prelude_program(crate::front_end::PRELUDE_SOURCE);
    let (program, diagnostics) = crate::check::check(&parsed, &prelude, src, &[]);
    let program = program.unwrap_or_else(|| panic!("{diagnostics:?}"));
    let program = crate::mono::instantiate(program).unwrap_or_else(|found| panic!("{found:?}"));
    let measured = payload_limit::measure(&program.enums, &program.structs);
    let mir = mir::build(&program);
    let machine = target_machine(OptLevel::O0).expect("the host is a target");
    let module = compile(
        &context,
        &program,
        &mir,
        "test.sisu",
        src,
        &machine,
        OptLevel::O0,
        false,
    );
    let data = machine.get_target_data();
    let mut found = Vec::new();
    for (e, bound) in program.enums.iter().zip(measured) {
        let bound = bound.unwrap_or_else(|| panic!("`{}` should have a bound", e.name));
        let value = module.get_struct_type(&format!("sisu.{}", e.name));
        // The size of the largest variant: each payload struct of a laid-out enum has a body.
        let payload = || {
            (e.variants.iter())
                .map(|v| {
                    let name = format!("sisu.{}.{}", e.name, v.name);
                    let payload = module.get_struct_type(&name).expect("a payload struct");
                    data.get_abi_size(&payload)
                })
                .max()
                .unwrap_or(0)
        };
        let laid_out = if e.variants.iter().all(|v| v.fields.is_empty()) {
            // An enum with no field is its tag integer: it has no struct, not even an opaque one.
            assert!(value.is_none(), "`{}` should have no struct type", e.name);
            let bits = std::num::NonZeroU32::new(enums::tag_bits(e.variants.len()))
                .expect("a tag has bits");
            let tag = context
                .custom_width_int_type(bits)
                .expect("LLVM has the tag");
            Some((
                payload(),
                data.get_abi_size(&tag),
                u64::from(data.get_abi_alignment(&tag)),
            ))
        } else {
            let value = value.expect("every enum with a field should have a named struct type");
            (!value.is_opaque()).then(|| {
                let (size, align) = (data.get_abi_size(&value), data.get_abi_alignment(&value));
                (payload(), size, u64::from(align))
            })
        };
        found.push((e.name.clone(), bound, laid_out));
    }
    found
}

#[test]
fn payload_bound_should_cover_the_llvm_layout_of_each_enum() {
    let programs = [ENUM_LAYOUTS, MANY_VARIANTS];
    let mut compared = Vec::new();
    for src in programs {
        for (name, bound, laid_out) in enum_layouts(src) {
            // An `Option`-shaped enum has the storage of its field: the bound is not checked
            // against a struct. Its holders are, which hold its value.
            let Some((payload, size, align)) = laid_out else {
                continue;
            };
            compared.push(name.clone());
            assert!(
                bound.payload >= payload,
                "{name}: {bound:?} < payload {payload}"
            );
            assert!(bound.value.size >= size, "{name}: {bound:?} < size {size}");
            assert_eq!(
                bound.value.align, align,
                "{name}: the alignment should be exact"
            );
        }
    }
    // Scalars, strings, arrays, classes and optionals; enums in enums; a box; a tag of two
    // bytes; generic instances, nested ones too; and the prelude's `Result`.
    let required = [
        "Scalars",
        "Mixed",
        "List",
        "Tree",
        "Tags",
        "Many",
        "Pair<u8>",
        "Wrap<Pair<u8>>",
        "Pair<Pair<u8>>",
        "Result<Scalars, string>",
        "Result<u8, Mixed>",
    ];
    for name in required {
        assert!(
            compared.iter().any(|n| n == name),
            "{name} was not compared: {compared:?}"
        );
    }
}

#[test]
fn payload_bound_should_be_exact_for_enums_with_no_optional_and_no_shape() {
    let layouts = enum_layouts(ENUM_LAYOUTS);
    let exact = |name: &str| {
        let (_, bound, laid_out) = layouts.iter().find(|(n, ..)| n == name).expect("the enum");
        let (payload, size, _) = laid_out.expect("a struct");
        (bound.payload, bound.value.size, payload, size)
    };
    for name in ["Tags", "List", "Tree"] {
        let (bound_payload, bound_size, payload, size) = exact(name);
        assert_eq!((bound_payload, bound_size), (payload, size), "{name}");
    }
}

const FIB: &str = "fn fib(n: i64) -> i64 {\n    if n < 2 { n } else { fib(n - 1) + fib(n - 2) }\n}\n\nfn main() {\n    print(fib(30))\n}\n";

/// `compiled` verifies each module, so a source that lowers to a broken one fails its row. The
/// panic message names the row.
#[test]
fn compile_should_verify_every_shape_of_control_flow() {
    let rows = [
        (
            "all paths return",
            "fn sign(n: i64) -> i64 {\n    if n < 0 { return -1 } else { return 1 }\n}\nfn main() { print(sign(2)) }",
        ),
        (
            "chain and short circuit",
            "fn main() {\n    print(1 < 2 <= 3)\n    print(true && false || true)\n}",
        ),
        (
            "loop body ending in return",
            "fn f() -> i64 {\n    loop { return 1 }\n    2\n}\nfn main() { print(f()) }",
        ),
        (
            "early return in main",
            "fn main() {\n    if true { return }\n    print(1)\n}",
        ),
        (
            "discarded body value",
            "fn g() { 1 }\nfn main() {\n    g()\n    if true { 1 } else { 2 }\n}",
        ),
        (
            "else if with short circuit in branch",
            "fn f(a: i64) -> i64 {\n    if a < 0 { -1 } else if a == 0 && true { 0 } else { 1 }\n}\nfn main() { print(f(2)) }",
        ),
    ];
    for (name, src) in rows {
        let context = Context::create();
        panic::catch_unwind(AssertUnwindSafe(|| compiled(&context, src)))
            .unwrap_or_else(|_| panic!("row {name:?} should compile to a verified module"));
    }
}

/// An `if` with one returning branch: that branch returns on its own, and the block after the
/// `if` is reached only from the other.
#[test]
fn verifies_one_returning_branch() {
    let context = Context::create();
    let module = compiled(
        &context,
        "fn a(c: bool) -> i64 {\n    if c { return 1 } else { 2 }\n}\nfn b(c: bool) -> i64 {\n    if c { 1 } else { return 2 }\n}\nfn main() {\n    print(a(true))\n}",
    );
    let ir = module.print_to_string().to_string();
    for name in ["a", "b"] {
        let body = function_body(&ir, &format!("define internal i64 @sisu.{name}("));
        assert_eq!(body.matches("\n  ret i64 ").count(), 2, "{body}");
        let preds: Vec<_> = body
            .lines()
            .filter_map(|l| l.split_once("; preds = ").map(|(_, preds)| preds))
            .collect();
        assert!(!preds.is_empty(), "{body}");
        assert!(preds.iter().all(|p| !p.contains(',')), "{body}");
    }
}

#[test]
fn print_bool_passes_a_zero_extended_i1() {
    let context = Context::create();
    let ir = compiled(&context, "fn main() { print(true) }")
        .print_to_string()
        .to_string();
    for wanted in [
        "declare void @sisu_print_bool(i1 zeroext)",
        "call void @sisu_print_bool(i1 zeroext",
    ] {
        assert!(ir.contains(wanted), "missing {wanted:?} in\n{ir}");
    }
}

/// `eprint` calls the runtime's standard error functions, one for each operand type, and
/// `print` still calls the standard output ones.
#[test]
fn eprint_calls_the_stderr_functions() {
    let context = Context::create();
    let ir = compiled(
        &context,
        "fn main() {\n    eprint(1)\n    eprint(true)\n    eprint('a')\n    eprint(\"s\")\n    print(2)\n}",
    )
    .print_to_string()
    .to_string();
    for wanted in [
        "call void @sisu_eprint_int(",
        "call void @sisu_eprint_bool(i1 zeroext",
        "call void @sisu_eprint_char(",
        "call void @sisu_eprint_str(",
        "call void @sisu_print_int(",
    ] {
        assert!(ir.contains(wanted), "missing {wanted:?} in\n{ir}");
    }
    assert!(!ir.contains("call void @sisu_print_str("), "{ir}");
}

/// Interpolation passes a `bool` to the runtime as `print` does.
#[test]
fn write_bool_should_pass_a_zero_extended_i1() {
    let context = Context::create();
    let ir = compiled(
        &context,
        "fn f(b: bool) -> string {\n    \"{b}\"\n}\nfn main() {}",
    )
    .print_to_string()
    .to_string();
    for wanted in [
        "declare ptr @sisu_write_bool(i1 zeroext, ptr)",
        "call ptr @sisu_write_bool(i1 zeroext",
    ] {
        assert!(ir.contains(wanted), "missing {wanted:?} in\n{ir}");
    }
}

/// The precision and the alignment cross to the runtime as a C `u8`, which the caller extends
/// with zeros, as for a `bool`; a `char` is already 32 bits and gets no extension.
#[test]
fn format_specs_should_pass_zero_extended_i8s() {
    let context = Context::create();
    let ir = compiled(
        &context,
        "fn f(x: f64, c: char) -> string {\n    \"{x:>8.2}{c}\"\n}\nfn main() {}",
    )
    .print_to_string()
    .to_string();
    for wanted in [
        "declare ptr @sisu_write_f64_fixed(double, i8 zeroext, ptr)",
        "call ptr @sisu_write_f64_fixed(double %",
        ", i8 zeroext 2, ptr",
        "declare ptr @sisu_pad(ptr, i64, i64, i8 zeroext)",
        ", i64 8, i8 zeroext 1)",
        "declare ptr @sisu_write_char(i32, ptr)",
    ] {
        assert!(ir.contains(wanted), "missing {wanted:?} in\n{ir}");
    }
}

#[test]
fn arithmetic_calls_overflow_intrinsics() {
    let context = Context::create();
    let ir = compiled(
        &context,
        "fn f(a: i64, b: i64) -> i64 { a * b - a / b }\n\nfn main() {\n    print(-f(1, 2))\n}",
    )
    .print_to_string()
    .to_string();
    for wanted in [
        "@llvm.smul.with.overflow.i64",
        "@llvm.ssub.with.overflow.i64",
        "sdiv",
        "call void @sisu_panic",
    ] {
        assert!(ir.contains(wanted), "missing {wanted:?} in\n{ir}");
    }
    // `a * b` and `a * b - a / b` start at column 31, `a / b` at 39, `-f(1, 2)` at 4:11.
    for message in [
        "test.sisu:1:31: integer overflow",
        "test.sisu:1:39: division by zero",
        "test.sisu:1:39: integer overflow",
        "test.sisu:4:11: integer overflow",
    ] {
        assert_panics_with(&ir, message);
    }
}

#[test]
fn division_guards_precede_the_division() {
    let context = Context::create();
    let ir = compiled(
        &context,
        "fn d(a: i64, b: i64) -> i64 { a / b }\nfn r(a: i64, b: i64) -> i64 { a % b }\nfn main() {}",
    )
    .print_to_string()
    .to_string();
    for (name, op) in [("d", "sdiv"), ("r", "srem")] {
        let header = format!("define internal i64 @sisu.{name}(");
        let body = function_body(&ir, &header);
        let lines: Vec<&str> = body.lines().map(str::trim).collect();
        let find = |wanted: &dyn Fn(&str) -> bool, what: &str| {
            instruction(&lines, wanted).unwrap_or_else(|| panic!("no {what} in\n{body}"))
        };
        let (op_at, _, op_text) = find(&|t| t.starts_with(&format!("{op} i64 ")), op);
        let (a, b) = op_text[op.len() + " i64 ".len()..]
            .split_once(", ")
            .unwrap_or_else(|| panic!("two operands in {op_text:?}"));
        // The zero guard tests the divisor; the `MIN / -1` guard tests both operands.
        let zero_test = format!("icmp eq i64 {b}, 0");
        let min_test = format!("icmp eq i64 {a}, -9223372036854775808");
        let neg_test = format!("icmp eq i64 {b}, -1");
        let (zero_at, zero, _) = find(&|t| t == zero_test, &zero_test);
        let (min_at, min, _) = find(&|t| t == min_test, &min_test);
        let (neg_at, neg, _) = find(&|t| t == neg_test, &neg_test);
        let (and_at, overflow, _) = find(
            &|t| t == format!("and i1 {min}, {neg}") || t == format!("and i1 {neg}, {min}"),
            "the `and` of the `MIN / -1` tests",
        );
        // Each guard branches on its own test: true to a panic block, false on to `ok`.
        let branch = |cond: &str| {
            let at = lines
                .iter()
                .position(|l| l.starts_with(&format!("br i1 {cond}, ")))
                .unwrap_or_else(|| panic!("no branch on {cond} in\n{body}"));
            let labels: Vec<_> = lines[at].split("label %").skip(1).collect();
            assert!(
                matches!(labels.as_slice(), [t, f] if t.starts_with("panic") && f.starts_with("ok")),
                "{}",
                lines[at]
            );
            at
        };
        // The zero guard, then the `MIN / -1` guard, then the operation itself.
        let order = [
            zero_at,
            branch(zero),
            min_at.min(neg_at),
            min_at.max(neg_at),
            and_at,
            branch(overflow),
            op_at,
        ];
        assert!(order.is_sorted(), "{order:?} in\n{body}");
        assert_eq!(
            lines.iter().filter(|l| l.starts_with("br i1 ")).count(),
            2,
            "{body}"
        );
    }
    for message in [
        "test.sisu:1:31: division by zero",
        "test.sisu:1:31: integer overflow",
        "test.sisu:2:31: division by zero",
        "test.sisu:2:31: integer overflow",
    ] {
        assert_panics_with(&ir, message);
    }
}

/// The body of the function `header` starts: up to its closing `}`.
fn function_body<'a>(ir: &'a str, header: &str) -> &'a str {
    ir.split_once(header)
        .and_then(|(_, rest)| rest.split("\n}").next())
        .unwrap_or_else(|| panic!("no {header} in\n{ir}"))
}

/// The first instruction `<value> = <text>` in `lines` whose text is `wanted`: its line
/// index, the value it defines and its text.
fn instruction<'a>(
    lines: &[&'a str],
    wanted: &dyn Fn(&str) -> bool,
) -> Option<(usize, &'a str, &'a str)> {
    lines.iter().enumerate().find_map(|(i, line)| {
        let (value, text) = line.split_once(" = ")?;
        wanted(text).then_some((i, value, text))
    })
}

/// Asserts that `ir` has a `sisu_panic` call that passes `message` and its byte length.
fn assert_panics_with(ir: &str, message: &str) {
    let constant = format!("c\"{message}\\00\"");
    let global = ir
        .lines()
        .find(|l| l.ends_with(&constant) || l.contains(&format!("{constant},")))
        .and_then(|l| l.split(" = ").next())
        .unwrap_or_else(|| panic!("no constant {constant} in\n{ir}"));
    let call = format!("@sisu_panic(ptr {global}, i64 {})", message.len());
    assert!(ir.contains(&call), "missing {call:?} in\n{ir}");
}

/// The helpers of an enum hand an inline enum field to its own helper by address. A copy in a
/// stack slot makes each frame as large as the field. Nested enums then need stack quadratic in
/// depth.
#[test]
fn helpers_should_pass_inline_enum_fields_by_address() {
    let context = Context::create();
    let ir = compiled(
        &context,
        "enum Inner {\n    P(string, i64, i64, i64)\n    Q\n}\nenum Outer {\n    W(Inner)\n    V\n}\nenum Tree {\n    Leaf\n    Node(Tree, Inner)\n}\nfn same(a: Outer, b: Outer, e: Tree, f: Tree) -> bool { a == b && e == f }\nfn keep(o: Outer) -> [Outer] { [o, o] }\nfn drop(o: Outer, t: Tree) {\n    let k = o\n    let u = t\n}\nfn main() {}",
    )
    .print_to_string()
    .to_string();
    for (header, callee) in [
        (
            "define internal i1 @sisu_rc.eq.Outer(ptr",
            "@sisu_rc.eq.Inner(",
        ),
        (
            "define internal void @sisu_rc.release.Outer(ptr",
            "@sisu_rc.release.Inner(",
        ),
        (
            "define internal void @sisu_rc.retain.Outer(ptr",
            "@sisu_rc.retain.Inner(",
        ),
        (
            "define internal void @sisu_rc.walk.Tree(ptr",
            "@sisu_rc.release.Inner(",
        ),
        (
            "define internal i1 @sisu_rc.eq_component.Tree(i32",
            "@sisu_rc.eq.Inner(",
        ),
    ] {
        let body = function_body(&ir, header);
        assert!(body.contains(callee), "{header}: no {callee}\n{body}");
        assert!(!body.contains("load %sisu.Inner"), "{header}:\n{body}");
        assert!(!body.contains("alloca %sisu.Inner"), "{header}:\n{body}");
    }
}

/// The operands of the one `sisu_free` call in `body`, as `(pointer, size, align)`.
fn free_operands(body: &str) -> (String, String, String) {
    let line = body
        .lines()
        .find_map(|l| l.trim().strip_prefix("call void @sisu_free(ptr "))
        .unwrap_or_else(|| panic!("no free in\n{body}"));
    let operands: Vec<&str> = line.trim_end_matches(')').split(", i64 ").collect();
    let [pointer, size, align] = operands[..] else {
        panic!("free operands in {line:?}")
    };
    (pointer.into(), size.into(), align.into())
}

/// The text of the instruction `<value> = <text>` in `body`.
fn defined<'a>(body: &'a str, value: &str) -> &'a str {
    body.lines()
        .find_map(|l| l.trim().strip_prefix(&format!("{value} = ")))
        .unwrap_or_else(|| panic!("no {value} in\n{body}"))
}

/// Under `--rc-checks`, a drop frees a block with the size and alignment it was allocated with.
/// `sisu_free` hands both to the allocator, which ignores them here, so Valgrind cannot catch a
/// wrong value.
#[test]
fn drop_should_free_with_the_allocated_layout() {
    let context = Context::create();
    let ir = compiled_with(
        &context,
        "fn main() {\n    let a = [1, 2, 3]\n    let b = [true, false]\n    let c: [i64?] = [None, 1]\n    print(a[0])\n}",
        true,
    )
    .print_to_string()
    .to_string();
    // An array: the 24-byte header plus `cap` elements, aligned to 8; the element sizes are
    // those of `literal_should_allocate_header_and_elements`, recomputed from the capacity. The
    // literal of each type in `main` allocates `24 + len * element_size` bytes, the size the drop
    // frees.
    for (helper, element_size, len) in [("[i64]", 8, 3), ("[bool]", 1, 2), ("[i64?]", 16, 2)] {
        let allocated = 24 + len * element_size;
        assert!(
            ir.contains(&format!("call ptr @sisu_alloc(i64 {allocated}, i64 8)")),
            "{helper}: no alloc of {allocated} bytes in\n{ir}"
        );
        let body = function_body(
            &ir,
            &format!("define internal void @\"sisu_rc.drop.{helper}\"(ptr"),
        );
        let (pointer, size, align) = free_operands(body);
        assert!(
            body.trim_start().starts_with(&format!("{pointer})")),
            "{body}"
        );
        assert_eq!(align, "8", "{body}");
        let elements = defined(body, &size)
            .strip_prefix("add nuw i64 ")
            .and_then(|operands| operands.strip_suffix(", 24"))
            .unwrap_or_else(|| panic!("size {size} is not elements + 24 in\n{body}"));
        let length = defined(body, elements)
            .strip_prefix("mul nuw i64 ")
            .and_then(|operands| operands.strip_suffix(&format!(", {element_size}")))
            .unwrap_or_else(|| panic!("{elements} is not cap * {element_size} in\n{body}"));
        assert!(
            defined(body, length).starts_with("load i64, ptr "),
            "{body}"
        );
    }
}

/// Under `--rc-checks`, an array drop frees the block using the header's capacity (field 2),
/// not its length (field 1).
#[test]
fn array_drop_should_free_the_size_of_its_capacity() {
    let context = Context::create();
    let ir = compiled_with(
        &context,
        "fn main() {\n    let a = [1, 2, 3]\n    print(a[0])\n}",
        true,
    )
    .print_to_string()
    .to_string();
    let body = function_body(&ir, "define internal void @\"sisu_rc.drop.[i64]\"(ptr");
    let (block, size, _) = free_operands(body);
    let elements = defined(body, &size)
        .strip_prefix("add nuw i64 ")
        .and_then(|operands| operands.split(", ").next())
        .unwrap_or_else(|| panic!("size {size} is not an add in\n{body}"));
    let capacity = defined(body, elements)
        .strip_prefix("mul nuw i64 ")
        .and_then(|operands| operands.split(", ").next())
        .unwrap_or_else(|| panic!("{elements} is not a multiplication in\n{body}"));
    let field = defined(body, capacity)
        .strip_prefix("load i64, ptr ")
        .and_then(|operands| operands.split(',').next())
        .unwrap_or_else(|| panic!("{capacity} is not a load in\n{body}"));
    assert!(
        defined(body, field).ends_with(&format!("{{ i64, i64, i64 }}, ptr {block}, i32 0, i32 2")),
        "{field} is not field 2 of the header in\n{body}"
    );
}

/// GIVEN a constructor and two field stores of an `[i64]`, and a constructor and one field store
/// of a `string`
/// WHEN the module is compiled
/// THEN each trim point tests `len > (cap >> 2)` inline before calling its trim helper (3 and 2
/// calls). Each helper is defined once at `-O2` as `noinline`, keeping the small-block check and
/// copy out of line.
#[test]
fn trim_should_call_one_function_per_type() {
    const FUNCTIONS: [(&str, usize); 2] =
        [("@\"sisu_rc.trim.[i64]\"", 3), ("@sisu_rc.trim.string", 2)];
    let context = Context::create();
    let module = optimized_after(
        &context,
        "struct Holder {\n    xs: [i64]\n    s: string\n}\n\nfn first(mut h: Holder, xs: [i64]) {\n    h.xs = xs[..1]\n}\n\nfn second(mut h: Holder, xs: [i64]) {\n    h.xs = xs[..2]\n}\n\nfn text(mut h: Holder, s: string) {\n    h.s = s[..1]\n}\n\nfn main(args: [string]) {\n    let n = args.len()\n    let mut h = Holder(xs: [0; n + 1], s: \"abc{n}\")\n    let xs = [7; n + 400]\n    first(mut h, xs)\n    second(mut h, xs)\n    text(mut h, \"{n} and more\")\n    print(h.xs.len() + h.s.len())\n}",
        OptLevel::O2,
        |module| {
            let ir = module.print_to_string().to_string();
            for (symbol, calls) in FUNCTIONS {
                assert_eq!(
                    ir.lines()
                        .filter(|l| l.contains(" = call ") && l.contains(&format!("{symbol}(")))
                        .count(),
                    calls,
                    "calls of {symbol} in\n{ir}"
                );
            }
            // Each trim point tests `len > (cap >> 2)` inline before calling the helper.
            assert!(
                ir.lines().filter(|l| l.contains("lshr i64")).count() >= 5,
                "expected inline quarter tests before trim helper calls in\n{ir}"
            );
        },
    );
    let ir = module.print_to_string().to_string();
    let mut outside = ir.clone();
    for (symbol, _) in FUNCTIONS {
        let mut headers = ir
            .lines()
            .filter(|l| l.starts_with("define ") && l.contains(&format!("{symbol}(")));
        let header = headers
            .next()
            .unwrap_or_else(|| panic!("{symbol} is not defined in\n{ir}"));
        assert!(
            headers.next().is_none(),
            "{symbol} is defined twice in\n{ir}"
        );
        let body = function_body(&ir, header);
        assert!(
            body.contains("lshr i64"),
            "the size test in {symbol}:\n{body}"
        );
        outside = outside.replace(body, "");
        let (_, group) = header
            .trim_end_matches(" {")
            .rsplit_once(" #")
            .unwrap_or_else(|| panic!("{symbol} has no attribute group in\n{ir}"));
        let attributes = ir
            .lines()
            .find(|l| l.starts_with(&format!("attributes #{group} =")))
            .unwrap_or_else(|| panic!("no attributes #{group} in\n{ir}"));
        assert!(attributes.contains("noinline"), "{symbol}: {attributes}");
    }
    assert!(
        !outside.contains("icmp ult i64") || !outside.contains(", 256"),
        "small-block test leaked outside trim helpers in\n{outside}"
    );
}

/// A program that compares two distinct arrays `depth` layers deep, so that LLVM cannot fold the
/// comparison to `true`.
fn nested_eq_program(depth: usize) -> String {
    let literal = format!("{}1{}", "[".repeat(depth), "]".repeat(depth));
    format!("fn main() {{\n    let a = {literal}\n    let b = {literal}\n    print(a == b)\n}}")
}

/// The symbol of the `==` helper of the array of `i64` that is `depth` layers deep.
fn nested_eq_helper(depth: usize) -> String {
    format!("sisu_rc.eq.{}i64{}", "[".repeat(depth), "]".repeat(depth))
}

/// The `==` helper of an array 8 or more layers deep is `noinline`, and the helper of a smaller
/// array is not: the cap starts at the eighth layer
#[test]
fn eq_helper_of_a_deep_array_should_not_be_inlined() {
    let context = Context::create();
    let module = compiled(&context, &nested_eq_program(9));
    let noinline = Attribute::get_named_enum_kind_id("noinline");
    for (depth, expected) in [(7, false), (8, true), (9, true)] {
        let symbol = nested_eq_helper(depth);
        let function = module
            .get_function(&symbol)
            .unwrap_or_else(|| panic!("{symbol} is not in the module"));
        assert_eq!(
            function
                .get_enum_attribute(AttributeLoc::Function, noinline)
                .is_some(),
            expected,
            "noinline on {symbol}"
        );
    }
}

/// Optional wrappers between array layers still count toward the 8-layer `noinline` cap.
#[test]
fn eq_helper_of_a_deep_array_with_optional_layer_should_not_be_inlined() {
    let src = "\
fn main() {
    let a: [[[[[[[[i64]]]?]]]]] = []
    let b: [[[[[[[[i64]]]?]]]]] = []
    print(a == b)
    let c: [[[[[[[i64]]]?]]]] = []
    let d: [[[[[[[i64]]]?]]]] = []
    print(c == d)
}
";
    let context = Context::create();
    let module = compiled(&context, src);
    let noinline = Attribute::get_named_enum_kind_id("noinline");
    for (symbol, expected) in [
        ("sisu_rc.eq.[[[[[[[[i64]]]?]]]]]", true),
        ("sisu_rc.eq.[[[[[[[i64]]]?]]]]", false),
    ] {
        let function = module
            .get_function(symbol)
            .unwrap_or_else(|| panic!("{symbol} is not in the module"));
        assert_eq!(
            function
                .get_enum_attribute(AttributeLoc::Function, noinline)
                .is_some(),
            expected,
            "noinline on {symbol}"
        );
    }
}

/// At `-O2`, the helpers of the layers below 8 go into the helper of layer 8. Each helper from
/// layer 8 up stays a function of its own
#[test]
fn eq_chain_of_a_deep_array_should_stay_in_separate_functions_at_o2() {
    let context = Context::create();
    let module = optimized_at(&context, &nested_eq_program(40), OptLevel::O2);
    let ir = module.print_to_string().to_string();
    let defined: Vec<&str> = ir
        .lines()
        .filter(|l| l.starts_with("define ") && l.contains("@\"sisu_rc.eq."))
        .collect();
    assert_eq!(defined.len(), 33, "the eq helpers defined:\n{defined:#?}");
    for depth in 8..=40 {
        let symbol = format!("@\"{}\"(", nested_eq_helper(depth));
        assert!(
            defined.iter().any(|l| l.contains(&symbol)),
            "{symbol} is not defined:\n{defined:#?}"
        );
    }
}

/// A `main` of `n` `print` statements.
fn prints_program(n: usize) -> String {
    let mut src = String::from("fn main() {\n");
    for i in 0..n {
        writeln!(src, "    print({i})").expect("writing to a `String` should not fail");
    }
    src + "}"
}

/// A `main` with one string of `n` interpolated `i64` parts.
fn interpolation_program(n: usize) -> String {
    format!(
        "fn main() {{\n    let x = 1\n    let s = \"{}\"\n    print(s.len())\n}}",
        "{x}".repeat(n)
    )
}

/// A `main` with one string of `n` copies of `{s}lit`: `2n` parts, a `string` local and a literal.
fn string_interpolation_program(n: usize) -> String {
    format!(
        "fn main() {{\n    let s = \"a\" + \"b\"\n    let r = \"{}\"\n    print(r.len())\n}}",
        "{s}lit".repeat(n)
    )
}

/// The most lines with `needle` that one basic block of `@sisu.main` holds.
fn most_lines_in_one_block(ir: &str, needle: &str) -> usize {
    let mut most = 0;
    let mut count = 0;
    for line in function_body(ir, "@sisu.main(").lines() {
        if !line.starts_with(' ') && line.contains(':') {
            count = 0;
        } else if line.contains(needle) {
            count += 1;
            most = most.max(count);
        }
    }
    most
}

#[test]
fn long_block_should_be_cut_at_o0() {
    const LIMIT: usize = BLOCK_CUT as usize;
    let context = Context::create();
    for (src, needle) in [
        (prints_program(2000), "@sisu_print_int("),
        (interpolation_program(2000), "@sisu_write_int("),
        // In the blocks of the `cap` fold, the only adds are the bounds of the 4000 parts and one
        // in `new_string`. They stay in one block when the fold is not cut.
        (string_interpolation_program(2000), " = add nuw i64 "),
    ] {
        let ir = compiled(&context, &src).print_to_string().to_string();
        let most = most_lines_in_one_block(&ir, needle);
        assert!(
            (1..=LIMIT + 1).contains(&most),
            "one block of @sisu.main holds {most} lines with {needle}"
        );
    }
}

#[test]
fn long_block_should_not_be_cut_at_o2() {
    let context = Context::create();
    let module = compiled_at(&context, &prints_program(2000), OptLevel::O2);
    let main = module
        .get_function("sisu.main")
        .expect("the module should define `sisu.main`");
    assert_eq!(main.count_basic_blocks(), 1);
}

/// A `main` that declares `n` mutable locals, then adds 1 to each of them.
fn mut_locals_program(n: usize) -> String {
    let mut src = String::from("fn main() {\n");
    for i in 0..n {
        writeln!(src, "    let mut _x{i} = {i}").expect("writing to a `String` should not fail");
    }
    for i in 0..n {
        writeln!(src, "    _x{i} += 1").expect("writing to a `String` should not fail");
    }
    src + "    print(_x0)\n}"
}

/// `src`, built and optimized at `level`.
fn optimized_at<'ctx>(context: &'ctx Context, src: &str, level: OptLevel) -> Module<'ctx> {
    optimized_after(context, src, level, |_| {})
}

/// `optimized_at`, where `before` first reads or changes the built module. This is the one place
/// in these tests that calls `optimize`, so a module is always optimized at the level that built
/// it: codegen writes different IR at each level. The test
/// `codegen_tests_should_call_optimize_only_in_optimized_after` checks this.
fn optimized_after<'ctx>(
    context: &'ctx Context,
    src: &str,
    level: OptLevel,
    before: impl FnOnce(&Module<'ctx>),
) -> Module<'ctx> {
    let module = compiled_at(context, src, level);
    before(&module);
    let machine = target_machine(level).expect("the host is a target");
    optimize(&module, &machine, level, None).expect("the module should optimize");
    module
}

/// Whether `function` is `optnone`.
fn is_optnone(function: FunctionValue<'_>) -> bool {
    let optnone = Attribute::get_named_enum_kind_id("optnone");
    (function.get_enum_attribute(AttributeLoc::Function, optnone)).is_some()
}

/// The allocas of `sisu.main` in `module`, and whether it is `optnone`.
fn main_allocas(module: &Module<'_>) -> (usize, bool) {
    let main = module
        .get_function("sisu.main")
        .expect("the module should define `sisu.main`");
    let allocas = (instructions(main).iter())
        .filter(|i| i.get_opcode() == InstructionOpcode::Alloca)
        .count();
    (allocas, is_optnone(main))
}

/// A `main` with `n` chained `@inline` functions, each with a `let mut` and a `while` loop
/// around its one call of the previous function.
fn inline_chain_program(n: usize) -> String {
    let mut src = String::from("@inline\nfn h0(x: i64) -> i64 { x + 1 }\n");
    for k in 1..=n {
        let prev = k - 1;
        writeln!(
            src,
            "@inline\nfn h{k}(x: i64) -> i64 {{\n    let mut acc = x\n    let mut i = 0\n    while i < 1 {{\n        acc += h{prev}(acc)\n        i += 1\n    }}\n    acc\n}}"
        )
        .expect("writing to a `String` should not fail");
    }
    writeln!(src, "fn main() {{\n    print(h{n}(0))\n}}")
        .expect("writing to a `String` should not fail");
    src
}

/// Each `hk` is well under `MEM2REG_LIMIT`, but inlining the whole chain into `sisu.main` pushes
/// it past the limit. The second `-O0` size check must mark `sisu.main` `optnone` after
/// `always-inline` and before `mem2reg`.
#[test]
fn inline_chain_over_the_limit_should_skip_mem2reg_at_o0() {
    let context = Context::create();
    let module = optimized_at(&context, &inline_chain_program(300), OptLevel::O0);
    module.verify().expect("the module should verify");
    let main = module
        .get_function("sisu.main")
        .expect("the module should define `sisu.main`");
    assert!(is_optnone(main), "`sisu.main` should be `optnone`");
    let ir = module.print_to_string().to_string();
    let body = function_body(&ir, "@sisu.main(");
    assert!(
        !body
            .lines()
            .any(|line| line.contains("call ") && line.contains("@sisu.h")),
        "`sisu.main` should hold no call of an `h` function:\n{body}"
    );
}

/// A function over `MEM2REG_LIMIT` marked `@inline` keeps `optnone` and loses `alwaysinline` at
/// `-O0`, so its call stays and the module verifies.
#[test]
fn large_inline_function_should_lose_alwaysinline_at_o0() {
    let n = 2000;
    let mut src = String::from("@inline\nfn big() -> i64 {\n");
    for i in 0..n {
        writeln!(src, "    let mut _x{i} = {i}").expect("writing to a `String` should not fail");
    }
    for i in 0..n {
        writeln!(src, "    _x{i} += 1").expect("writing to a `String` should not fail");
    }
    src.push_str("    _x0\n}\nfn main() {\n    print(big())\n}\n");
    let context = Context::create();
    let module = optimized_at(&context, &src, OptLevel::O0);
    module.verify().expect("the module should verify");
    let alwaysinline = Attribute::get_named_enum_kind_id("alwaysinline");
    let big = module
        .get_function("sisu.big")
        .expect("the module should define `sisu.big`");
    assert!(is_optnone(big), "`sisu.big` should be `optnone`");
    assert!(
        big.get_enum_attribute(AttributeLoc::Function, alwaysinline)
            .is_none(),
        "`sisu.big` should lose `alwaysinline`"
    );
    let ir = module.print_to_string().to_string();
    let body = function_body(&ir, "@sisu.main(");
    assert!(
        body.contains("@sisu.big("),
        "`sisu.main` should keep the call to `sisu.big`:\n{body}"
    );
}

/// The `main` of 2000 mutable locals has 4000 allocas and more than 4000 blocks. `mem2reg` would
/// take time that grows with the allocas times the blocks, so at `-O0` the function is `optnone`.
#[test]
fn function_too_large_for_mem2reg_should_be_optnone_at_o0() {
    let context = Context::create();
    let module = optimized_at(&context, &mut_locals_program(2000), OptLevel::O0);
    let (allocas, optnone) = main_allocas(&module);
    assert!(optnone, "`sisu.main` is not `optnone`");
    assert!(allocas >= 2000, "`sisu.main` keeps {allocas} allocas");
}

#[test]
fn small_function_should_keep_mem2reg_at_o0() {
    let context = Context::create();
    let module = optimized_at(&context, &mut_locals_program(10), OptLevel::O0);
    let (allocas, optnone) = main_allocas(&module);
    assert!(!optnone, "`sisu.main` is `optnone`");
    assert_eq!(allocas, 0, "`mem2reg` should promote each alloca");
}

#[test]
fn function_too_large_for_mem2reg_should_not_be_optnone_at_o2() {
    let context = Context::create();
    let module = optimized_at(&context, &mut_locals_program(2000), OptLevel::O2);
    let optnone: Vec<_> = (module.get_functions())
        .filter(|&f| is_optnone(f))
        .map(|f| f.get_name().to_string_lossy().into_owned())
        .collect();
    assert!(optnone.is_empty(), "`optnone` at `-O2`: {optnone:?}");
}

/// A new block has room for exactly its length: `[v; n]` stores `n` into both the length and
/// the capacity, whatever `n` is.
#[test]
fn alloc_array_should_set_the_capacity_to_the_length() {
    let context = Context::create();
    let ir = compiled(
        &context,
        "fn make(n: i64) -> [i64] { [0; n] }\nfn main() {}",
    )
    .print_to_string()
    .to_string();
    let make = function_body(&ir, "define internal { ptr, ptr, i64 } @sisu.make(i64");
    assert!(
        make.contains("call { ptr, ptr, i64 } @\"sisu_rc.fill.[i64]\"("),
        "{make}"
    );
    let body = function_body(
        &ir,
        "define internal { ptr, ptr, i64 } @\"sisu_rc.fill.[i64]\"(",
    );
    // The pointer that the one allocation returns.
    let block = body
        .lines()
        .find_map(|l| {
            let (value, text) = l.trim().split_once(" = ")?;
            text.starts_with("call ptr @sisu_alloc_fast(")
                .then_some(value)
        })
        .unwrap_or_else(|| panic!("no allocation in\n{body}"));
    // The value stored into field `index` of an array header.
    let stored = |index: u32| {
        let field = body
            .lines()
            .find_map(|l| {
                let (value, text) = l.trim().split_once(" = ")?;
                text.contains(&format!(
                    "{{ i64, i64, i64 }}, ptr {block}, i32 0, i32 {index}"
                ))
                .then_some(value)
            })
            .unwrap_or_else(|| panic!("no field {index} in\n{body}"));
        body.lines()
            .find_map(|l| {
                let operands = l.trim().strip_prefix("store i64 ")?;
                let (value, rest) = operands.split_once(", ptr ")?;
                rest.starts_with(field).then_some(value)
            })
            .unwrap_or_else(|| panic!("no store to field {index} in\n{body}"))
    };
    assert_eq!(stored(2), stored(1), "{body}");
}

const STRING_PROGRAM: &str =
    "fn main() {\n    let mut s = \"a\" + \"b\"\n    s += \"c\"\n    print(s)\n}";

/// Asserts that `size`, a value in `body`, is a string block's header plus its capacity: `add
/// nuw i64 24, <cap>`, with `<cap>` loaded from the capacity field of `block`.
fn assert_header_plus_capacity(body: &str, block: &str, size: &str) {
    // The value defined by the instruction `<value> = <text>`.
    let text = |value: &str| {
        body.lines()
            .find_map(|l| l.trim().strip_prefix(&format!("{value} = ")))
            .unwrap_or_else(|| panic!("no {value} in\n{body}"))
    };
    let cap = text(size)
        .strip_prefix("add nuw i64 24, ")
        .unwrap_or_else(|| panic!("size {size} is not 24 + cap in\n{body}"));
    let field = text(cap)
        .strip_prefix("load i64, ptr ")
        .and_then(|operands| operands.strip_suffix(", align 8"))
        .unwrap_or_else(|| panic!("{cap} is not a load in\n{body}"));
    assert!(
        text(field).ends_with(&format!("ptr {block}, i32 0, i32 {}", layout::CAP)),
        "{field} is not {block}'s capacity field in\n{body}"
    );
}

/// Under `--rc-checks`, a string drop frees its header plus its capacity, the size of the
/// last `sisu_alloc` or `sisu_realloc`.
#[test]
fn string_drop_should_free_header_and_capacity() {
    let context = Context::create();
    let ir = compiled_with(&context, STRING_PROGRAM, true)
        .print_to_string()
        .to_string();
    let body = function_body(&ir, "define internal void @sisu_rc.drop.string(ptr");
    let line = body
        .lines()
        .find_map(|l| l.trim().strip_prefix("call void @sisu_free(ptr "))
        .unwrap_or_else(|| panic!("no free in\n{body}"));
    let operands: Vec<&str> = line.trim_end_matches(')').split(", i64 ").collect();
    let [pointer, size, align] = operands[..] else {
        panic!("free operands in {line:?}")
    };
    assert!(
        body.trim_start().starts_with(&format!("{pointer})")),
        "{body}"
    );
    assert_eq!(align, "8", "{body}");
    assert_header_plus_capacity(body, pointer, size);
}

/// A string append that outgrows its block reallocates it from the size it was allocated with:
/// the header plus the old capacity, not the new one. The join helper does the reallocation.
#[test]
fn string_grow_should_reallocate_from_the_old_capacity() {
    let context = Context::create();
    let ir = compiled(&context, STRING_PROGRAM)
        .print_to_string()
        .to_string();
    let body = function_body(
        &ir,
        "define internal { ptr, ptr, i64 } @sisu_rc.concat.string(",
    );
    let line = body
        .split_once("call ptr @sisu_realloc(ptr ")
        .and_then(|(_, rest)| rest.lines().next())
        .unwrap_or_else(|| panic!("no realloc in\n{body}"));
    let operands: Vec<&str> = line.trim_end_matches(')').split(", i64 ").collect();
    let [block, old_size, align, _] = operands[..] else {
        panic!("realloc operands in {line:?}")
    };
    assert_eq!(align, "8", "{body}");
    assert_header_plus_capacity(body, block, old_size);
}

/// A `push` that cannot fit another element panics at the call, not at its argument. The call
/// starts at `xs` on line 3, column 5. Its argument starts at column 13.
#[test]
fn push_should_report_array_is_too_large_at_the_call() {
    let context = Context::create();
    let ir = compiled(
        &context,
        "fn main() {\n    let mut xs = [1]\n    xs.push(2)\n    print(xs.len())\n}",
    )
    .print_to_string()
    .to_string();
    assert_panics_with(&ir, "test.sisu:3:5: array is too large");
}

/// A full block grows to the larger of one more element and its double capacity. The double is
/// capped at the most elements a block can have. So the IR takes `umin` of the double and that
/// count, then `umax` with `len + 1`. An `[i64]` block has a 24-byte header and 8-byte elements.
/// Its size stays at most `i64::MAX` rounded down to the alignment of 8.
#[test]
fn push_should_grow_to_the_larger_of_one_more_and_the_capped_double() {
    let context = Context::create();
    let ir = compiled(
        &context,
        "fn main() {\n    let mut xs = [1]\n    xs.push(2)\n    print(xs.len())\n}",
    )
    .print_to_string()
    .to_string();
    let body = function_body(&ir, "define internal void @sisu.main(");
    let lines: Vec<&str> = body.lines().map(str::trim).collect();
    let largest = (9_223_372_036_854_775_807_u64 - 8 + 1 - 24) / 8;
    let (capped_at, capped, text) =
        instruction(&lines, &|t| t.starts_with("call i64 @llvm.umin.i64(i64 "))
            .unwrap_or_else(|| panic!("no umin in\n{body}"));
    let operands = text
        .strip_prefix("call i64 @llvm.umin.i64(i64 ")
        .and_then(|rest| rest.strip_suffix(')'))
        .and_then(|rest| rest.split_once(", i64 "))
        .unwrap_or_else(|| panic!("umin operands in {text:?}"));
    assert_eq!(operands.1, largest.to_string(), "{body}");
    let Some((_, double, _)) = instruction(&lines, &|t| {
        t.starts_with("mul nuw i64 ") && t.ends_with(", 2")
    }) else {
        panic!("no double in\n{body}")
    };
    assert_eq!(operands.0, double, "{body}");
    let (extreme_at, _, text) = instruction(&lines, &|t| t.starts_with("call i64 @llvm.umax.i64("))
        .unwrap_or_else(|| panic!("no umax in\n{body}"));
    let (min_operand, needed) = text
        .strip_prefix("call i64 @llvm.umax.i64(i64 ")
        .and_then(|rest| rest.strip_suffix(')'))
        .and_then(|rest| rest.split_once(", i64 "))
        .unwrap_or_else(|| panic!("umax operands in {text:?}"));
    assert_eq!(min_operand, capped, "{body}");
    assert!(capped_at < extreme_at, "{body}");
    let defines = |line: &&str| {
        line.strip_prefix(needed)
            .and_then(|rest| rest.strip_prefix(" = add nuw i64 "))
            .is_some_and(|rest| rest.ends_with(", 1"))
    };
    assert!(
        lines.iter().any(defines),
        "{needed} is not a length plus 1 in\n{body}"
    );
}

/// GIVEN programs that use an enum of 2 KiB or more at each site
///   (local, call, array, optional, `match` and box)
/// WHEN they compile
/// THEN only an `alloca` or a `getelementptr` names the type of such an enum
///
/// A first-class value of such a type costs LLVM time and memory for each of its elements.
/// Instruction selection crashes at 65 536 of them.
#[test]
fn wide_enum_should_stay_in_memory_at_each_site() {
    let programs = [
        include_str!("../../tests/run/wide_enum.sisu"),
        include_str!("../../tests/run/wide_enum_local.sisu"),
        include_str!("../../tests/run/wide_enum_call.sisu"),
        include_str!("../../tests/run/wide_enum_array.sisu"),
        include_str!("../../tests/run/wide_enum_optional.sisu"),
        include_str!("../../tests/run/wide_enum_match.sisu"),
        include_str!("../../tests/run/wide_enum_any.sisu"),
    ];
    for program in programs {
        let context = Context::create();
        let ir = compiled(&context, program).print_to_string().to_string();
        let wide = ["E3", "E4", "E5", "E6", "E7"].map(|name| format!("%sisu.{name}"));
        for line in ir.lines() {
            let in_memory = line.starts_with('%')
                || line.contains(" = alloca ")
                || line.contains(" = getelementptr ");
            let named = wide.iter().any(|name| {
                line.split(|c: char| !(c.is_alphanumeric() || matches!(c, '%' | '.')))
                    .any(|word| word == name)
            });
            assert!(in_memory || !named, "{line}");
        }
    }
}

/// GIVEN `wide_struct.sisu`, with a struct `W` of 33 `i64` fields (264 bytes) and a struct `N` of
///   32 (256 bytes) at each site
/// AND `wide_struct_any.sisu`, which passes and returns each through an `any I`
/// WHEN each compiles
/// THEN only a type line, an `alloca` or a `getelementptr` names `%sisu.W`
/// AND some other line, such as a `load`, names `%sisu.N`, so a limit that moves fails one of the
///   two
#[test]
fn wide_struct_should_stay_in_memory_at_each_site() {
    let programs = [
        include_str!("../../tests/run/wide_struct.sisu"),
        include_str!("../../tests/run/wide_struct_any.sisu"),
    ];
    let names = |line: &str, name: &str| {
        line.split(|c: char| !(c.is_alphanumeric() || matches!(c, '%' | '.')))
            .any(|word| word == name)
    };
    let in_memory = |line: &str| {
        line.starts_with('%') || line.contains(" = alloca ") || line.contains(" = getelementptr ")
    };
    for program in programs {
        let context = Context::create();
        let ir = compiled(&context, program).print_to_string().to_string();
        for line in ir.lines() {
            assert!(in_memory(line) || !names(line, "%sisu.W"), "{line}");
        }
        assert!(
            ir.lines()
                .any(|line| !in_memory(line) && names(line, "%sisu.N")),
            "no value of `%sisu.N` outside memory in\n{ir}"
        );
    }
}

/// GIVEN programs that copy an enum of over 256 bytes, which stays in memory
/// WHEN they compile
/// THEN no `memcpy` has the same place as its source and its destination
///
/// Valgrind on ARM64 reports such a copy as an overlap.
#[test]
fn wide_enum_copy_should_never_copy_a_place_onto_itself() {
    let programs = [
        include_str!("../../tests/run/wide_enum_boxed.sisu"),
        include_str!("../../tests/run/wide_enum_no_niche.sisu"),
        include_str!("../../tests/run/wide_enum_match.sisu"),
        include_str!("../../tests/run/wide_enum_shapes.sisu"),
    ];
    for program in programs {
        let context = Context::create();
        let ir = compiled(&context, program).print_to_string().to_string();
        let calls = ir
            .lines()
            .filter_map(|line| line.split_once("@llvm.memcpy"));
        for (_, call) in calls {
            let arguments = call.split_once('(').map_or("", |(_, arguments)| arguments);
            let places: Vec<&str> = arguments
                .split(", ")
                .filter_map(|argument| argument.strip_prefix("ptr align "))
                .filter_map(|argument| argument.split_once(' ').map(|(_, place)| place))
                .collect();
            assert!(places.len() != 2 || places[0] != places[1], "{call}");
        }
    }
}

/// GIVEN `wide_struct.sisu`, which copies a struct of 264 bytes, which stays in memory
/// WHEN it compiles
/// THEN no `memcpy` has the same place as its source and its destination
#[test]
fn wide_struct_copy_should_never_copy_a_place_onto_itself() {
    let context = Context::create();
    let ir = compiled(&context, include_str!("../../tests/run/wide_struct.sisu"))
        .print_to_string()
        .to_string();
    let calls = ir
        .lines()
        .filter_map(|line| line.split_once("@llvm.memcpy"));
    for (_, call) in calls {
        let arguments = call.split_once('(').map_or("", |(_, arguments)| arguments);
        let places: Vec<&str> = arguments
            .split(", ")
            .filter_map(|argument| argument.strip_prefix("ptr align "))
            .filter_map(|argument| argument.split_once(' ').map(|(_, place)| place))
            .collect();
        assert!(places.len() != 2 || places[0] != places[1], "{call}");
    }
}

/// An `eq` helper answers "equal" for one pointer on both sides only when its type's `==` is
/// reflexive. Where an `f64` is reachable or a struct writes `eq`, one block may differ from
/// itself. Only two `null`s are equal at once.
#[test]
fn same_pointer_shortcut_should_be_taken_only_when_equality_is_reflexive() {
    let context = Context::create();
    let ir = compiled(
        &context,
        "struct Node: Eq {\n    value: i64\n    fn eq(self, other: Self) -> bool { self.value == other.value }\n}\nfn same(e: [i64], f: [i64], g: [f64], h: [f64], i: [Node], j: [Node], k: [Node?], l: [Node?]) -> bool { e == f && g == h && i == j && k == l }\nfn main() {}",
    )
    .print_to_string()
    .to_string();
    for (helper, reflexive) in [
        ("@\"sisu_rc.eq.[i64]\"(ptr", true),
        ("@\"sisu_rc.eq.[f64]\"(ptr", false),
        // A written `eq` on a struct need not be reflexive, so only `null` matches at once.
        ("@\"sisu_rc.eq.[Node]\"(ptr", false),
        ("@\"sisu_rc.eq.[Node?]\"(ptr", false),
    ] {
        let body = function_body(&ir, &format!("define internal i1 {helper}"));
        // The shortcut is a pointer comparison against another pointer, not against `null`.
        let between_pointers = body
            .lines()
            .any(|line| line.contains("icmp eq ptr ") && !line.ends_with(", null"));
        assert_eq!(between_pointers, reflexive, "{helper}:\n{body}");
        // Every helper still tests for `null`, which is all a non-reflexive one may stop at.
        let against_null = body
            .lines()
            .any(|line| line.contains("icmp eq ptr ") && line.ends_with(", null"));
        assert!(against_null, "{helper}:\n{body}");
    }
}

/// A value of an array or a string may cover only part of its block, so the same block on both
/// sides is not the same value: the "equal at once" branch of an `eq` helper also needs the same
/// data and the same length. Each word is found by data flow, from the parameters of the helper
/// (block, data and length of `a`, then of `b`) to the `icmp` operands of that branch.
#[test]
fn eq_helpers_should_compare_data_and_length_before_answering_equal_at_once() {
    let context = Context::create();
    let ir = compiled(
        &context,
        "fn same(a: [i64], b: [i64], s: string, t: string) -> bool { a == b && s == t }\nfn main() {}",
    )
    .print_to_string()
    .to_string();
    for helper in ["@\"sisu_rc.eq.[i64]\"(ptr", "@sisu_rc.eq.string(ptr"] {
        let body = function_body(&ir, &format!("define internal i1 {helper}"));
        let lines: Vec<&str> = body.lines().map(str::trim).collect();
        let [_, data_a, len_a, _, data_b, len_b] = parameters(body)[..] else {
            panic!("{helper} should take two values of three words:\n{body}");
        };
        let at_once = lines
            .iter()
            .find_map(|l| l.strip_prefix("br i1 ")?.split_once(", label %equal,"))
            .map_or_else(
                || panic!("no branch to `equal` in {helper}:\n{body}"),
                |(cond, _)| cond,
            );
        let pairs = compared_pairs(&lines, at_once);
        for (a, b, word) in [(data_a, data_b, "data"), (len_a, len_b, "length")] {
            assert!(
                pairs.contains(&(a, b)) || pairs.contains(&(b, a)),
                "{helper}: no comparison of the {word} in {pairs:?}:\n{body}"
            );
        }
    }
}

/// The box of a recursive enum is compared by pointer first only when no `f64` is reachable from
/// the enum.
#[test]
fn enum_box_shortcut_should_be_taken_only_when_equality_is_reflexive() {
    let context = Context::create();
    let ir = compiled(
        &context,
        "enum Ints {\n    Nil\n    Cons(i64, Ints)\n}\nenum Floats {\n    Nil\n    Cons(f64, Floats)\n}\nfn main() {\n    print(Ints.Nil == Ints.Nil)\n    print(Floats.Nil == Floats.Nil)\n}",
    )
    .print_to_string()
    .to_string();
    for (helper, reflexive) in [
        ("@sisu_rc.eq_component.Ints(i32", true),
        ("@sisu_rc.eq_component.Floats(i32", false),
    ] {
        let body = function_body(&ir, &format!("define internal i1 {helper}"));
        let between_pointers = body
            .lines()
            .any(|line| line.contains("icmp eq ptr ") && !line.ends_with(", null"));
        assert_eq!(between_pointers, reflexive, "{helper}:\n{body}");
    }
}

/// `eq_component` queues the links it still has to compare, so it never calls itself: a call
/// per level of a left-deep value would overflow the stack.
#[test]
fn eq_component_should_not_call_an_eq_component_helper() {
    let context = Context::create();
    let ir = compiled(
        &context,
        "enum E {\n    Leaf\n    Node(E, E)\n}\nfn main() {\n    print(E.Node(E.Leaf, E.Leaf) == E.Leaf)\n}",
    )
    .print_to_string()
    .to_string();
    let body = function_body(&ir, "define internal i1 @sisu_rc.eq_component.E(i32");
    assert!(!body.contains("@sisu_rc.eq_component."), "{body}");
}

/// `Pair` has a link and then a struct field with a written `eq`. `eq_component` compares in
/// field order. It queues the link, enters it, and calls the struct's `eq` only after it pops
/// the queue, in the `resume` block. So no call of it comes before that block.
#[test]
fn eq_component_should_compare_a_field_after_a_link_only_when_it_resumes() {
    let context = Context::create();
    let ir = compiled(
        &context,
        "struct C: Eq {\n    n: i64\n    fn eq(self, other: Self) -> bool { self.n == other.n }\n}\nenum E {\n    Leaf\n    Pair(E, C)\n}\nfn main() {\n    print(E.Pair(E.Leaf, C(n: 1)) == E.Leaf)\n}",
    )
    .print_to_string()
    .to_string();
    let body = function_body(&ir, "define internal i1 @sisu_rc.eq_component.E(i32");
    assert_eq!(body.matches("@sisu_rc.eq.C(").count(), 1, "{body}");
    let (before, after) = body
        .split_once("\nresume:")
        .unwrap_or_else(|| panic!("no resume block in\n{body}"));
    assert!(!before.contains("@sisu_rc.eq.C("), "{body}");
    assert!(after.contains("@sisu_rc.eq.C("), "{body}");
}

#[test]
fn scalar_optional_is_a_pair() {
    let context = Context::create();
    let ir = compiled(&context, "fn f(x: i64?) -> i64? { x }\nfn main() {}")
        .print_to_string()
        .to_string();
    assert!(
        ir.contains("define internal { i1, i64 } @sisu.f({ i1, i64 }"),
        "{ir}"
    );
}

/// A tag is the smallest of 8, 16 and 32 bits that holds the variant count.
#[test]
fn tag_bits_should_hold_the_variant_count() {
    for (count, bits) in [(1, 8), (256, 8), (257, 16), (65_536, 16), (65_537, 32)] {
        assert_eq!(enums::tag_bits(count), bits, "{count} variants");
    }
}

/// Each layer of a niche takes the next spare value while its storage holds it: a `bool` with
/// 254 layers is an `i8` whose empty value is 255, and the 255th layer is a pair. An enum of 255
/// variants has one spare tag, so `E?` is `E` and `E??` is a pair.
#[test]
fn niche_should_run_out_past_its_storage() {
    let context = Context::create();
    let variants = (0..255)
        .map(|v| format!("    V{v}\n"))
        .collect::<Vec<_>>()
        .concat();
    let src = format!("enum E {{\n{variants}}}\nfn main() {{\n    let _ = E.V0\n}}\n");
    let (program, diagnostics) = check_alone(&parse_ok(&src), &src, &[]);
    let program = program.unwrap_or_else(|| panic!("{diagnostics:?}"));
    let program = crate::mono::instantiate(program).unwrap_or_else(|found| panic!("{found:?}"));
    let machine = target_machine(OptLevel::O0).expect("the host is a target");
    let mir = mir::build(&program);
    let analyses = Analyses::new(&program, &mir, &src);
    let unit = Unit::whole(mir.functions.len());
    let mut codegen = Codegen::new(
        &context,
        &program,
        &mir,
        &analyses,
        &unit,
        "test.sisu",
        &src,
        &machine,
        OptLevel::O0,
        false,
    );
    codegen.lay_out_types();
    let layers = |ty, k| (0..k).fold(ty, |ty, _| Type::optional(ty));
    let pair = |value| {
        Some(
            context
                .struct_type(&[context.bool_type().into(), value], false)
                .into(),
        )
    };
    let i8_type = context.i8_type().into();
    assert_eq!(codegen.llvm_type(layers(Type::BOOL, 254)), Some(i8_type));
    assert_eq!(codegen.llvm_type(layers(Type::BOOL, 255)), pair(i8_type));
    let e = Type::intern(TypeKind::Enum(EnumId(0), TypeArgs::NONE));
    let e_type = codegen.enum_layout(EnumId(0)).ty;
    assert_eq!(codegen.llvm_type(layers(e, 1)), Some(e_type));
    assert_eq!(codegen.llvm_type(layers(e, 2)), pair(e_type));
}

/// The LLVM type of each local, from its `alloca`, and the value that its first value stores.
/// A call that takes the local leads back to its slot, so the test does not depend on the order
/// of the `alloca`s.
/// An optional is a spare value of the payload where it has one, and `null` for one layer around
/// a pointer. Every other optional is a `{ i1, T }` pair. An `Option`-shaped enum has one variant
/// with no payload and one with one field. It is that field's storage in either order of its
/// variants, and its payload-free variant is the field's spare value. Every other enum is tagged.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one table of rows, each a type and its layout"
)]
fn niche_layouts_should_follow_the_payload() {
    let rows = [
        ("char?", "None", "i32", Some("i32 1114112")),
        ("char??", "None", "i32", Some("i32 1114113")),
        ("bool?", "None", "i8", Some("i8 2")),
        ("bool??", "None", "i8", Some("i8 3")),
        ("E", "E.B", "i8", Some("i8 1")),
        ("E?", "None", "i8", Some("i8 2")),
        (
            "[i64]?",
            "None",
            "{ ptr, ptr, i64 }",
            Some("{ ptr, ptr, i64 } zeroinitializer"),
        ),
        (
            "string??",
            "None",
            "{ i1, { ptr, ptr, i64 } }",
            Some("{ i1, { ptr, ptr, i64 } } zeroinitializer"),
        ),
        (
            "i64?",
            "None",
            "{ i1, i64 }",
            Some("{ i1, i64 } zeroinitializer"),
        ),
        ("u8?", "None", "{ i1, i8 }", None),
        (
            "f64?",
            "None",
            "{ i1, double }",
            Some("{ i1, double } zeroinitializer"),
        ),
        ("Maybe", "Maybe.Nothing", "i32", Some("i32 1114112")),
        ("Flag", "Flag.Unset", "i8", Some("i8 2")),
        ("Chain", "Chain.End", "ptr", Some("ptr null")),
        ("Rev", "Rev.Nothing", "i32", Some("i32 1114112")),
        ("Maybe?", "None", "i32", Some("i32 1114113")),
        ("Link", "Link.End", "%sisu.Link", None),
        ("Wide", "Wide.A", "%sisu.Wide", None),
        ("Two", "Two.A('a')", "%sisu.Two", None),
    ];
    let context = Context::create();
    let lets = (rows.iter().enumerate())
        .map(|(i, (ty, init, ..))| {
            format!("    let x{i}: {ty} = {init}\n    print(x{i} == {init})\n    take{i}(x{i})\n")
        })
        .collect::<Vec<_>>()
        .concat();
    let takers = (rows.iter().enumerate())
        .map(|(i, (ty, ..))| format!("fn take{i}(x: {ty}) {{}}\n"))
        .collect::<Vec<_>>()
        .concat();
    let enums = "enum Maybe {\n    Nothing\n    Just(char)\n}\n\
        enum Flag {\n    Unset\n    Set(bool)\n}\n\
        enum Chain {\n    End\n    Next(Chain)\n}\n\
        enum Rev {\n    Just(char)\n    Nothing\n}\n\
        enum Link {\n    End\n    Next(Link?)\n}\n\
        enum Wide {\n    A\n    B(i64)\n}\n\
        enum Two {\n    A(char)\n    B(char)\n}\n";
    let src = format!(
        "enum E {{\n    A\n    B\n}}\n{enums}{takers}fn main() {{\n    let _ = E.A\n    let _ = E.B\n{lets}}}\n"
    );
    let module = compiled(&context, &src);
    let main = module
        .get_function("sisu.main")
        .expect("the module should define `main`");
    let code = instructions(main);
    for (i, (ty, _, llvm, first)) in rows.iter().enumerate() {
        // `take{i}` gets `x{i}` through its slot, maybe through a temporary: follow the copies
        // back to the slot that holds the value of the `let`.
        let call = (code.iter())
            .find(|c| {
                CallSiteValue::try_from(**c)
                    .ok()
                    .and_then(CallSiteValue::get_called_fn_value)
                    .is_some_and(|f| f.get_name().to_str() == Ok(&format!("sisu.take{i}")))
            })
            .unwrap_or_else(|| panic!("no call of `take{i}` in\n{}", module.print_to_string()));
        // An array or a string is passed as its three words: take the value they came from.
        let mut argument = operand_of(*call, 0);
        if let Some(part) = argument
            .as_instruction_value()
            .filter(|part| part.get_opcode() == InstructionOpcode::ExtractValue)
        {
            argument = operand_of(part, 0);
        }
        let (_, slot) = if let Some(first) = first {
            let (initial, slot) = stored_trail(&code, argument);
            assert_eq!(
                &initial.print_to_string().to_string(),
                first,
                "the first value of {ty}"
            );
            (initial, slot)
        } else if *ty == "u8?" {
            // Small structs up to 8 bytes store field-by-field to avoid an LLVM 23.1 SLP crash.
            let load = argument
                .as_instruction_value()
                .expect("the argument of `take` should be a load");
            let slot = operand_of(load, 0)
                .into_pointer_value()
                .as_instruction()
                .expect("the load should read an alloca");
            let mut field_stores = Vec::new();
            for instr in &code {
                if instr.get_opcode() == InstructionOpcode::Store
                    && let Some(gep) = operand_of(*instr, 1)
                        .into_pointer_value()
                        .as_instruction()
                        .filter(|g| {
                            g.get_opcode() == InstructionOpcode::GetElementPtr
                                && operand_of(*g, 0) == operand_of(load, 0)
                        })
                {
                    let idx = operand_of(gep, 2).print_to_string().to_string();
                    let val = operand_of(*instr, 0).print_to_string().to_string();
                    field_stores.push((idx, val));
                }
            }
            assert_eq!(
                field_stores,
                [
                    ("i32 0".to_string(), "i1 false".to_string()),
                    ("i32 1".to_string(), "i8 0".to_string()),
                ],
                "u8? None should store zero into both fields"
            );
            (argument, Some(slot))
        } else {
            let load = argument
                .as_instruction_value()
                .filter(|i| i.get_opcode() == InstructionOpcode::Load)
                .expect("the argument of `take` should be a load");
            let slot = operand_of(load, 0)
                .into_pointer_value()
                .as_instruction()
                .expect("the load should read an alloca");
            (argument, Some(slot))
        };
        let slot = slot.unwrap_or_else(|| panic!("the argument of `take{i}` should be a load"));
        let allocated = slot
            .get_allocated_type()
            .expect("an `alloca` should have a type")
            .print_to_string()
            .to_string();
        // A named struct prints as its definition: `%sisu.E = type { .. }`.
        let allocated = allocated.split(" = type ").next().unwrap_or(&allocated);
        assert_eq!(allocated, *llvm, "{ty} should be {llvm}");
    }
}

/// An enum with no field is its tag integer, never a struct `{ tag }`: `FastISel` on x86-64 does
/// not select a load, store or return of a struct. `Many` has 300 variants, so its tag is an
/// `i16`. No payload struct holds an enum, so no `{ i8 }` or `{ i16 }` type is left.
#[test]
fn fieldless_enum_should_be_its_tag_integer() {
    let context = Context::create();
    let many = MANY_VARIANTS
        .split("\nfn main()")
        .next()
        .expect("a split has a part");
    let src = format!(
        "enum Two {{\n    A\n    B\n}}\nenum One {{\n    Only\n}}\n{many}\n\
         fn two(x: Two) -> Two {{ x }}\nfn one(x: One) -> One {{ x }}\n\
         fn many(x: Many) -> Many {{ x }}\n\
         fn main() {{\n    two(Two.A)\n    one(One.Only)\n    many(Many.V0)\n}}\n"
    );
    let module = compiled(&context, &src);
    for name in ["Two", "One", "Many"] {
        assert!(
            module.get_struct_type(&format!("sisu.{name}")).is_none(),
            "{name} should have no struct type"
        );
    }
    for (name, tag) in [
        ("two", context.i8_type()),
        ("one", context.i8_type()),
        ("many", context.i16_type()),
    ] {
        let function = (module.get_function(&format!("sisu.{name}")))
            .unwrap_or_else(|| panic!("no function {name}"));
        assert_eq!(
            function.get_type(),
            tag.fn_type(&[tag.into()], false),
            "{name}"
        );
    }
    let ir = module.print_to_string().to_string();
    for width in ["i8", "i16"] {
        let line = format!("= type {{ {width} }}");
        assert!(!ir.contains(&line), "{line} in\n{ir}");
    }
}

/// `==` on a `bool` is `xor` and `not`, because `FastISel` on x86-64 does not select `icmp` on
/// `i1`. The generated `eq` helpers of an array and of an optional compare `bool`s too.
#[test]
fn bool_equality_should_build_no_icmp_on_i1() {
    let context = Context::create();
    let ir = compiled(
        &context,
        "fn eq(a: bool, b: bool) -> bool { a == b }\n\
         fn opt(a: bool?, b: bool?) -> bool { a == b }\n\
         fn same<T: Eq>(a: T, b: T) -> bool { a == b }\n\
         fn main() {\n    print([true] == [false])\n    print(same(true, false))\n    \
         print(same(Some(true), None))\n    print(eq(true, true))\n    \
         print(opt(None, Some(false)))\n}",
    )
    .print_to_string()
    .to_string();
    for line in ir.lines() {
        assert!(
            !line.contains("icmp eq i1 ") && !line.contains("icmp ne i1 "),
            "{line}"
        );
    }
    let body = function_body(&ir, "define internal i1 @sisu.eq(");
    let xors: Vec<&str> = body
        .lines()
        .map(str::trim)
        .filter(|l| l.contains(" = xor i1 "))
        .collect();
    let [first, second] = xors.as_slice() else {
        panic!("`eq` should have two `xor i1` lines in\n{body}");
    };
    let (result, operands) = first
        .split_once(" = xor i1 ")
        .expect("a split at the opcode");
    // The operands are the two parameters, which `eq` reads back from their slots.
    let slots: Vec<&str> = (operands.split(", "))
        .map(|operand| {
            let load = (body.lines().map(str::trim))
                .find_map(|l| l.strip_prefix(&format!("{operand} = load i1, ptr ")))
                .unwrap_or_else(|| panic!("{operand} should be a load of an `i1` in\n{body}"));
            load.split(',').next().unwrap_or_default()
        })
        .collect();
    assert!(
        slots.len() == 2 && slots[0] != slots[1],
        "the first `xor` should take the two parameters: {first}"
    );
    assert_eq!(
        *second,
        format!(
            "{} = xor i1 {result}, true",
            second.split(" = ").next().unwrap_or_default()
        ),
        "the second `xor` should negate the first"
    );
}

/// `!=` on an `i64` is one `icmp ne`, not an `icmp eq` and a `not`. On a `bool` it is one `xor`,
/// because `FastISel` on x86-64 does not select `icmp` on `i1`.
#[test]
fn scalar_not_equal_should_be_one_instruction() {
    let context = Context::create();
    let ir = compiled(
        &context,
        "fn f(a: i64, b: i64) -> bool { a != b }\nfn g(a: bool, b: bool) -> bool { a != b }\nfn main() {}",
    )
    .print_to_string()
    .to_string();
    let f = function_body(&ir, "define internal i1 @sisu.f(");
    assert_eq!(f.matches("icmp ne i64 ").count(), 1, "{f}");
    assert!(!f.contains("icmp eq"), "{f}");
    assert!(!f.contains("xor"), "{f}");
    let g = function_body(&ir, "define internal i1 @sisu.g(");
    assert_eq!(g.matches("xor i1 ").count(), 1, "{g}");
    assert!(!g.contains("icmp"), "{g}");
}

/// The object whose count `text`, an instruction `<op> i64 <count>, ...`, uses: the pointer
/// `<count>` is loaded from in `lines`.
fn count_owner<'a>(lines: &[&'a str], text: &str) -> Option<&'a str> {
    let count = i64_operand(text)?;
    let load = format!("{count} = load i64, ptr ");
    lines
        .iter()
        .find_map(|l| l.strip_prefix(load.as_str()))?
        .split(", ")
        .next()
}

/// Asserts that in `body` the RC check of `kind` guards `step`, the first instruction
/// `<op> i64 <count>, ...` that uses an object's count: before `step`, the count of that object
/// is loaded and compared signed against 1, and the branch on the result goes to a block that
/// calls `sisu_rc_fault(i32 <kind>)`.
fn assert_count_checked(body: &str, kind: u32, step: &dyn Fn(&str) -> bool) {
    let lines: Vec<&str> = body.lines().map(str::trim).collect();
    let (step_at, _, step_text) =
        instruction(&lines, step).unwrap_or_else(|| panic!("no count step in\n{body}"));
    let object = count_owner(&lines, step_text)
        .unwrap_or_else(|| panic!("{step_text:?} should use a loaded count in\n{body}"));
    let (test_at, dead, _) = instruction(&lines, &|t| {
        t.starts_with("icmp slt i64 ")
            && t.ends_with(", 1")
            && count_owner(&lines, t) == Some(object)
    })
    .unwrap_or_else(|| panic!("no signed test of {object}'s count against 1 in\n{body}"));
    let branch_at = assert_faults_on(&lines, dead, kind, body);
    assert!([test_at, branch_at, step_at].is_sorted(), "{body}");
}

/// Asserts that the branch on `dead` in `lines` goes, when `dead` holds, to a block that
/// calls `sisu_rc_fault(i32 <kind>)`; returns the branch's line index.
fn assert_faults_on(lines: &[&str], dead: &str, kind: u32, body: &str) -> usize {
    let branch = format!("br i1 {dead}, label %");
    let branch_at = lines
        .iter()
        .position(|l| l.starts_with(&branch))
        .unwrap_or_else(|| panic!("no branch on {dead} in\n{body}"));
    let fault = lines[branch_at][branch.len()..]
        .split(',')
        .next()
        .expect("a branch should name its true label");
    let fault_at = lines
        .iter()
        .position(|l| l.starts_with(&format!("{fault}:")))
        .unwrap_or_else(|| panic!("no block {fault} in\n{body}"));
    assert_eq!(
        lines.get(fault_at + 1).copied(),
        Some(format!("call void @sisu_rc_fault(i32 {kind})").as_str()),
        "{body}"
    );
    branch_at
}

#[test]
fn rc_checks_should_guard_retain_release_drop_and_exit() {
    let context = Context::create();
    // `fill` shares one array among its slots; `write` makes a shared array unique.
    let src = format!(
        "fn fill(n: i64) -> [[i64]] {{ [[1]; n] }}\nfn write(xs: [i64]) -> [i64] {{\n    let mut ys = xs\n    ys[0] = 1\n    ys\n}}\n{FIB}"
    );
    let ir = compiled_with(&context, &src, true)
        .print_to_string()
        .to_string();
    let retain = function_body(&ir, "define internal void @sisu_rc.retain(ptr");
    assert_count_checked(retain, 0, &|t| {
        t.starts_with("add i64 ") && t.ends_with(", 1")
    });
    let fill = function_body(
        &ir,
        "define internal { ptr, ptr, i64 } @\"sisu_rc.fill.[[i64]]\"(",
    );
    // The loop's counter steps with `add nuw`; the count gains its extra references with `add`.
    assert_count_checked(fill, 0, &|t| t.starts_with("add i64 "));
    let unique = function_body(&ir, "define internal void @\"sisu_rc.unique.[i64]\"(ptr");
    assert_count_checked(unique, 1, &|t| {
        t.starts_with("icmp eq i64 ") && t.ends_with(", 1")
    });
    let main = function_body(&ir, "define i32 @main(i32 %argc, ptr %argv)");
    let (_, after_check) = main
        .split_once("call void @sisu_rc_check_exit()")
        .unwrap_or_else(|| panic!("no exit check in\n{main}"));
    assert!(after_check.contains("ret i32 0"), "{main}");
}

/// Asserts that `body` checks the loaded box count `< 1` before `count == 1`, branching to
/// `rc.fault*` (`sisu_rc_fault(1)`) or `rc.ok*` where `count == 1` lives. Returns the box pointer,
/// the `slt`/`br`/`eq` line indices, and the `rc.ok*` block label.
fn assert_box_count_checked<'a>(
    label: &str,
    body: &'a str,
) -> (&'a str, usize, usize, usize, &'a str) {
    let eq_step = |t: &str| t.starts_with("icmp eq i64 ") && t.ends_with(", 1");
    assert_count_checked(body, 1, &eq_step);

    let lines: Vec<&str> = body.lines().map(str::trim).collect();
    let (eq_at, _, eq_text) = instruction(&lines, &eq_step)
        .unwrap_or_else(|| panic!("{label}: no uniqueness check in\n{body}"));
    let count_val = i64_operand(eq_text)
        .unwrap_or_else(|| panic!("{label}: {eq_text:?} should use an i64 count in\n{body}"));
    let box_ptr = count_owner(&lines, eq_text)
        .unwrap_or_else(|| panic!("{label}: {eq_text:?} should use a loaded box count in\n{body}"));
    let (slt_at, dead, _) = instruction(&lines, &|t| {
        t.starts_with("icmp slt i64 ")
            && t.ends_with(", 1")
            && i64_operand(t) == Some(count_val)
            && count_owner(&lines, t) == Some(box_ptr)
    })
    .unwrap_or_else(|| {
        panic!("{label}: no `< 1` check reusing loaded count {count_val} of {box_ptr} in\n{body}")
    });
    let (branch_at, fault_lbl, ok_lbl) = cond_branch(&lines, dead)
        .unwrap_or_else(|| panic!("{label}: no branch on {dead} in\n{body}"));
    assert_eq!(
        assert_faults_on(&lines, dead, 1, body),
        branch_at,
        "{label}: fault branch should match conditional branch in\n{body}"
    );
    assert!(
        fault_lbl.starts_with("rc.fault") && ok_lbl.starts_with("rc.ok"),
        "{label}: expected rc.fault/rc.ok targets, got {fault_lbl}/{ok_lbl} in\n{body}"
    );
    assert_eq!(
        block_of(body, eq_at),
        Some(ok_lbl),
        "{label}: uniqueness check should live in {ok_lbl} in\n{body}"
    );
    (box_ptr, slt_at, branch_at, eq_at, ok_lbl)
}

/// GIVEN a program with a recursive enum that unboxes a boxed payload.
/// WHEN codegen compiles it with `--rc-checks`.
/// THEN `@sisu_rc.unbox.Expr` checks `count < 1` before loading payload or testing `count == 1`.
#[test]
fn rc_checks_should_guard_box_unbox_before_payload_load() {
    let context = Context::create();
    let src = "\
enum Expr {
    Num(i64)
    Add(Expr, Expr)
}

fn swap(e: Expr) -> Expr {
    match e {
        Add(l, r) => Expr.Add(r, l)
        other => other
    }
}

fn main() {
    let c = swap(Expr.Add(Expr.Num(1), Expr.Num(2)))
    print(c)
}
";
    let ir = compiled_with(&context, src, true)
        .print_to_string()
        .to_string();
    let body = function_body(&ir, "define internal ptr @sisu_rc.unbox.Expr(ptr");
    let (box_ptr, slt_at, branch_at, eq_at, ok_lbl) =
        assert_box_count_checked("unbox_checked", body);
    let lines: Vec<&str> = body.lines().map(str::trim).collect();

    let gep_suffix = format!("ptr {box_ptr}, i32 0, i32 1");
    let (gep_at, payload_ptr, _) = instruction(&lines, &|t| {
        t.starts_with("getelementptr ") && t.ends_with(gep_suffix.as_str())
    })
    .unwrap_or_else(|| panic!("no payload GEP from {box_ptr} in\n{body}"));
    let load_prefix = format!("load %sisu.Expr, ptr {payload_ptr},");
    let (load_at, _, _) = instruction(&lines, &|t| t.starts_with(load_prefix.as_str()))
        .unwrap_or_else(|| panic!("no payload load from {payload_ptr} in\n{body}"));

    assert!(
        [slt_at, branch_at, eq_at, gep_at, load_at].is_sorted(),
        "count check should precede payload load in\n{body}"
    );
    assert_eq!(
        block_of(body, gep_at),
        Some(ok_lbl),
        "payload GEP should live in {ok_lbl} in\n{body}"
    );
    assert_eq!(
        block_of(body, load_at),
        Some(ok_lbl),
        "payload load should live in {ok_lbl} in\n{body}"
    );
}

/// GIVEN a program that generates `unbox`, `drop_box`, and `unique_box` helpers.
/// WHEN codegen compiles it with and without `--rc-checks`.
/// THEN checked `drop_box` and `unique_box` guard count, and plain builds omit `@sisu_rc_fault`.
#[test]
fn rc_checks_should_keep_box_drop_unique_and_plain_builds_unchanged() {
    let context = Context::create();
    let src = "\
struct Node {
    val: i64
    next: Node?
}

enum Expr {
    Num(i64)
    Add(Expr, Expr)
}

fn swap(e: Expr) -> Expr {
    match e {
        Add(l, r) => Expr.Add(r, l)
        other => other
    }
}

fn main() {
    let mut n = Node(val: 1, next: Node(val: 2, next: None))
    let m = n
    n.next?.val = 3
    n.next = None
    let c = swap(Expr.Add(Expr.Num(1), Expr.Num(2)))
    print(m.val)
    print(c)
}
";
    let checked = compiled_with(&context, src, true)
        .print_to_string()
        .to_string();
    for (label, header) in [
        (
            "drop_box_checked, unchanged",
            "define internal ptr @sisu_rc.drop_box.Node(ptr",
        ),
        (
            "unique_box_checked, unchanged",
            "define internal void @sisu_rc.unique_box.Node(ptr",
        ),
    ] {
        let body = function_body(&checked, header);
        assert_box_count_checked(label, body);
    }

    let plain = compiled_with(&context, src, false)
        .print_to_string()
        .to_string();
    for (label, header) in [
        (
            "unbox_plain, unchanged",
            "define internal ptr @sisu_rc.unbox.Expr(ptr",
        ),
        (
            "drop_box_plain, unchanged",
            "define internal ptr @sisu_rc.drop_box.Node(ptr",
        ),
        (
            "unique_box_plain, unchanged",
            "define internal void @sisu_rc.unique_box.Node(ptr",
        ),
    ] {
        let body = function_body(&plain, header);
        assert!(
            !body.contains("@sisu_rc_fault"),
            "{label}: plain build should emit no @sisu_rc_fault in\n{body}"
        );
    }
}

/// `fn main() { let s = "hi"; take(move s); print(s) }`: the mir of a read after a move, which
/// the certifier would reject.
fn print_after_move() -> mir::Function {
    let whole = |local| Place {
        local,
        projections: Vec::new(),
        borrow: false,
        guard: false,
    };
    let assign = |dest, value| Statement::Assign { dest, value };
    let mut b = mir::tests::Builder::new("main");
    let s = b.local("s", Type::STRING);
    b.block(
        vec![
            assign(Some(s), Rvalue::CopyStr("hi".into())),
            assign(
                None,
                Rvalue::Call {
                    func: FuncId(0),
                    args: vec![mir::Operand::Move(s)],
                    borrowed: vec![false],
                    span: Span::new(0, 0),
                    quiet: false,
                },
            ),
            assign(
                None,
                Rvalue::Print {
                    stream: Stream::Stdout,
                    operand: mir::Operand::Read(whole(s)),
                    calls: false,
                },
            ),
            Statement::ScopeRelease(s),
        ],
        Terminator::Return(None),
    );
    b.finish()
}

#[test]
fn read_after_move_should_fault() {
    let context = Context::create();
    let module = compiled_from(
        &context,
        "fn take(s: string) {}
fn main() {}",
        true,
        |mir| {
            let main = mir.functions.iter_mut().find(|f| f.name == "main");
            *main.expect("the source should define `main`") = print_after_move();
        },
    );
    let ir = module.print_to_string().to_string();
    let main = function_body(&ir, "@sisu.main(");
    let lines: Vec<&str> = main.lines().map(str::trim).collect();
    // The move empties `s`'s slot; the print then reads the slot, and null tests what it loaded.
    let (slot_ty, zero) = moved_slot(Type::STRING);
    let moved = format!("store {slot_ty} {zero}, ptr ");
    let moved_at = lines
        .iter()
        .position(|l| l.starts_with(moved.as_str()))
        .unwrap_or_else(|| panic!("no move in\n{main}"));
    let slot = lines[moved_at][moved.len()..]
        .split(',')
        .next()
        .expect("a store should name its address");
    let print_at = lines
        .iter()
        .position(|l| l.starts_with("call void @sisu_print_str("))
        .unwrap_or_else(|| panic!("no print in\n{main}"));
    let between = &lines[moved_at..print_at];
    let (_, _, null) = null_test(between, (slot, slot_ty), main);
    let branch_at = assert_faults_on(&lines, null, 2, main);
    assert!(branch_at < print_at, "{main}");
}

const MOVED_ROOT_SOURCE: &str = "enum Shape {\n    Dot\n    Circle(i64)\n}\nstruct Holder {\n    n: i64\n    xs: [i64]\n    shape: Shape\n}\nfn make_holder() -> Holder { Holder(n: 1, xs: [1, 2], shape: Shape.Dot) }\nfn make_array() -> [i64] { [1, 2] }\nfn take_holder(h: Holder) {}\nfn take_array(xs: [i64]) {}\nfn main() {}";

/// The LLVM type of the slot of a local of the counted type `ty`, and the zero that a move leaves
/// in it: an array or a string is three words, and an object a pointer.
fn moved_slot(ty: Type) -> (&'static str, &'static str) {
    if layout::three_words(ty) {
        ("{ ptr, ptr, i64 }", "zeroinitializer")
    } else {
        ("ptr", "null")
    }
}

/// In `lines`, the test for `null` of the object that the slot `slot` of type `slot_ty` holds:
/// the load of the slot, then, for three words, the extraction of the block, then the `icmp`.
/// Returns the line indexes of the load and the `icmp`, and the `icmp`'s value.
fn null_test<'a>(
    lines: &[&'a str],
    (slot, slot_ty): (&str, &str),
    body: &str,
) -> (usize, usize, &'a str) {
    let (load_at, loaded, _) = instruction(lines, &|t| {
        t.starts_with(&format!("load {slot_ty}, ptr {slot},"))
    })
    .unwrap_or_else(|| panic!("no load of {slot} in\n{body}"));
    let object = if slot_ty == "ptr" {
        loaded
    } else {
        let extract = format!("extractvalue {slot_ty} {loaded}, 0");
        instruction(lines, &|t| t == extract)
            .unwrap_or_else(|| panic!("no block of {loaded} in\n{body}"))
            .1
    };
    let (null_at, null, _) = instruction(lines, &|t| t == format!("icmp eq ptr {object}, null"))
        .unwrap_or_else(|| panic!("no null test of {object} in\n{body}"));
    (load_at, null_at, null)
}

/// Builds `main` as `r = make(); take(move r); <what>(r)`, which the certifier would reject, and
/// asserts that `<what>` reaches `r`'s root slot only after a null test that calls
/// `sisu_rc_fault(2)`: the first instructions after the call to `take` are that test.
/// `what` gives the statements after the move and the terminator of `bb0`; `bb1` returns.
fn assert_root_read_faults(
    root: Type,
    (make, take): (&str, &str),
    what: impl FnOnce(LocalId) -> (Vec<Statement>, Terminator),
) {
    let context = Context::create();
    let module = compiled_from(&context, MOVED_ROOT_SOURCE, true, |mir| {
        let func = |name: &str| {
            let at = mir.functions.iter().position(|f| f.name == name);
            FuncId(at.expect("the source should define the function"))
        };
        let call = |func, args: Vec<mir::Operand>| Statement::Assign {
            dest: None,
            value: Rvalue::Call {
                func,
                borrowed: vec![false; args.len()],
                args,
                span: Span::new(0, 0),
                quiet: false,
            },
        };
        let mut b = mir::tests::Builder::new("main");
        let r = b.local("r", root);
        let (after, term) = what(r);
        let mut stmts = vec![
            Statement::Assign {
                dest: Some(r),
                value: Rvalue::Call {
                    func: func(make),
                    args: Vec::new(),
                    borrowed: Vec::new(),
                    span: Span::new(0, 0),
                    quiet: false,
                },
            },
            call(func(take), vec![mir::Operand::Move(r)]),
        ];
        stmts.extend(after);
        b.block(stmts, term);
        b.block(Vec::new(), Terminator::Return(None));
        let main = mir.functions.iter_mut().find(|f| f.name == "main");
        *main.expect("the source should define `main`") = b.finish();
    });
    let ir = module.print_to_string().to_string();
    let main = function_body(&ir, "@sisu.main(");
    let lines: Vec<&str> = main.lines().map(str::trim).collect();
    let take_at = lines
        .iter()
        .position(|l| l.starts_with("call void @sisu.take_"))
        .unwrap_or_else(|| panic!("no call to take in\n{main}"));
    let (slot_ty, zero) = moved_slot(root);
    let moved = format!("store {slot_ty} {zero}, ptr ");
    let slot = lines[..take_at]
        .iter()
        .rev()
        .find_map(|l| l.strip_prefix(moved.as_str()))
        .and_then(|rest| rest.split(',').next())
        .unwrap_or_else(|| panic!("no move in\n{main}"));
    let after = &lines[take_at + 1..];
    let (load_at, null_at, null) = null_test(after, (slot, slot_ty), main);
    // The load, the extraction of a block, the test, then the branch.
    let words = usize::from(layout::three_words(root));
    assert_eq!((load_at, null_at), (0, 1 + words), "{main}");
    let branch_at = assert_faults_on(&lines, null, 2, main);
    assert_eq!(branch_at, take_at + 3 + words, "{main}");
}

fn whole_place(local: LocalId) -> Place {
    Place {
        local,
        projections: Vec::new(),
        borrow: false,
        guard: false,
    }
}

#[test]
fn make_unique_of_a_moved_array_should_fault() {
    let array = Type::intern(TypeKind::Array(Type::I64));
    assert_root_read_faults(array, ("make_array", "take_array"), |r| {
        (
            vec![Statement::MakeUnique {
                place: whole_place(r),
                start: mir::UniqueStart::Root,
            }],
            Terminator::Goto(BlockId(1)),
        )
    });
}

#[test]
fn check_of_a_moved_array_faults() {
    let array = Type::intern(TypeKind::Array(Type::I64));
    assert_root_read_faults(array, ("make_array", "take_array"), |r| {
        let element = Place {
            projections: vec![Projection::Index {
                index: mir::Operand::Const(Const::Int(0, Type::I64)),
                span: Span::new(0, 0),
            }],
            ..whole_place(r)
        };
        (
            vec![Statement::Check(element)],
            Terminator::Goto(BlockId(1)),
        )
    });
}

#[test]
fn main_flushes_stdout_before_the_exit_check_and_the_return() {
    let context = Context::create();
    for rc_checks in [false, true] {
        let ir = compiled_with(&context, FIB, rc_checks)
            .print_to_string()
            .to_string();
        let main = function_body(&ir, "define i32 @main(i32 %argc, ptr %argv)");
        let flush = main
            .find("call void @sisu_flush_stdout()")
            .unwrap_or_else(|| panic!("no flush in\n{main}"));
        let after = main.find("ret i32 0").expect("main returns 0");
        assert!(flush < after, "{main}");
        if rc_checks {
            let check = main
                .find("call void @sisu_rc_check_exit()")
                .expect("exit check");
            assert!(flush < check, "{main}");
        }
    }
}

/// A build with the RC checks calls `sisu_rc_fault` and `sisu_rc_check_exit`, and the same source
/// without them calls neither.
#[test]
fn rc_check_symbols_should_appear_only_in_an_rc_checks_build() {
    let context = Context::create();
    let src = FIB;
    for (rc_checks, present) in [(false, false), (true, true)] {
        let ir = compiled_with(&context, src, rc_checks)
            .print_to_string()
            .to_string();
        for symbol in ["sisu_rc_fault", "sisu_rc_check_exit"] {
            assert_eq!(
                ir.contains(symbol),
                present,
                "{symbol:?} with rc_checks {rc_checks} in\n{ir}"
            );
        }
    }
}

/// Only the C entry point is visible outside the module: every other function, helpers
/// included, is internal, so `-O2` can inline and specialise it.
#[test]
fn module_should_export_only_main() {
    let context = Context::create();
    let ir = compiled(
        &context,
        &format!("fn f(xs: [[i64]]) -> [[i64]] {{ xs }}\n{FIB}"),
    )
    .print_to_string()
    .to_string();
    let defined: Vec<&str> = ir.lines().filter(|l| l.starts_with("define ")).collect();
    assert!(defined.len() > 4, "{ir}");
    for line in defined {
        assert!(
            line.starts_with("define i32 @main(") || line.starts_with("define internal "),
            "{line}"
        );
    }
}

#[test]
fn user_function_names_are_prefixed() {
    let context = Context::create();
    let ir = compiled(&context, FIB).print_to_string().to_string();
    for wanted in [
        "define internal i64 @sisu.fib(i64",
        "define internal void @sisu.main()",
        "define i32 @main(i32 %argc, ptr %argv)",
    ] {
        assert!(ir.contains(wanted), "missing {wanted:?} in\n{ir}");
    }
}

#[test]
fn u8_add_uses_unsigned_overflow() {
    let context = Context::create();
    let ir = compiled(
        &context,
        "fn f(a: u8, b: u8) -> u8 { a + b }\nfn main() { print(f(1, 2)) }",
    )
    .print_to_string()
    .to_string();
    for wanted in [
        "define internal i8 @sisu.f(i8",
        "@llvm.uadd.with.overflow.i8",
    ] {
        assert!(ir.contains(wanted), "missing {wanted:?} in\n{ir}");
    }
}

#[test]
fn u8_compare_is_unsigned() {
    let context = Context::create();
    let ir = compiled(
        &context,
        "fn f(a: u8, b: u8) -> bool { a < b }\nfn main() { print(f(1, 2)) }",
    )
    .print_to_string()
    .to_string();
    assert!(ir.contains("icmp ult i8"), "missing `icmp ult i8` in\n{ir}");
}

/// A block is the 24-byte header, then the elements at their ABI size.
#[test]
fn literal_should_allocate_header_and_elements() {
    let context = Context::create();
    let ir = compiled(
        &context,
        "fn main() {\n    let a = [1, 2, 3]\n    let b = [true, false]\n    let c: [i64?] = [None, 1]\n}",
    )
    .print_to_string()
    .to_string();
    // 24 + 3 * 8, 24 + 2 * 1 and 24 + 2 * 16 bytes, aligned to the header's 8.
    for wanted in [
        "call ptr @sisu_alloc_small(i64 48)",
        "call ptr @sisu_alloc_small(i64 26)",
        "call ptr @sisu_alloc_small(i64 56)",
    ] {
        assert!(ir.contains(wanted), "missing {wanted:?} in\n{ir}");
    }
}

/// Reading `xs[i]` from a local neither retains nor releases the array.
#[test]
fn fast_path_should_skip_the_base_count() {
    let context = Context::create();
    let ir = compiled(
        &context,
        "fn f(xs: [i64]) -> [i64] {\n    print(xs[0] + xs[1])\n    xs\n}\nfn main() {}",
    )
    .print_to_string()
    .to_string();
    let body = function_body(&ir, "define internal { ptr, ptr, i64 } @sisu.f(ptr");
    let (before, _) = body
        .split_once("call void @sisu_print_int(")
        .unwrap_or_else(|| panic!("no print in\n{body}"));
    for unwanted in ["@sisu_rc.retain(", "@\"sisu_rc.release.[i64]\"("] {
        assert!(
            !before.contains(unwanted),
            "{unwanted:?} before the print in\n{body}"
        );
    }
}

/// A string pattern compares the scrutinee with its literal's global borrowed: the test calls
/// the string `eq` helper and retains nothing. A retained global is never freed, so neither
/// Valgrind nor `--rc-checks` would see the extra count; only the IR shows it.
#[test]
fn string_pattern_should_borrow_its_literal() {
    let context = Context::create();
    let ir = compiled(
        &context,
        "fn f(s: string) -> i64 {\n    match s {\n        \"hi\" => 1\n        _ => 0\n    }\n}\nfn main() {}",
    )
    .print_to_string()
    .to_string();
    let body = function_body(&ir, "define internal i64 @sisu.f(ptr");
    assert!(
        body.contains("@sisu_rc.eq.string("),
        "no string comparison in\n{body}"
    );
    assert!(!body.contains("@sisu_rc.retain"), "a retain in\n{body}");
}

/// The runtime's print functions touch only memory the module cannot reach (their buffer,
/// `errno`) and what a pointer argument points to, which they read, and never unwind, but
/// they can exit the process, so they are not `willreturn`. `sisu_str_compare` only reads its
/// arguments' bytes.
#[test]
fn print_declarations_carry_attributes() {
    let context = Context::create();
    let ir = compiled(
        &context,
        "fn main() { print(1)\n    print(true)\n    print(\"s\")\n    print(\"a\" < \"b\") }",
    )
    .print_to_string()
    .to_string();
    let own = "memory(inaccessiblemem: readwrite, errnomem: readwrite)";
    let reads = "memory(argmem: read, inaccessiblemem: readwrite, errnomem: readwrite)";
    for (name, memory) in [
        ("sisu_print_int", own),
        ("sisu_print_bool", own),
        ("sisu_print_str", reads),
        ("sisu_eprint_int", own),
        ("sisu_eprint_bool", own),
        ("sisu_eprint_char", own),
        ("sisu_eprint_str", reads),
        ("sisu_str_compare", "memory(argmem: read)"),
    ] {
        let attributes = attributes(&ir, name);
        for wanted in ["nounwind", memory] {
            assert!(attributes.contains(wanted), "{name}: {attributes}");
        }
        assert!(!attributes.contains("willreturn"), "{name}: {attributes}");
    }
}

/// `print(n)` of an `i64` stays the runtime's `sisu_print_int` call: no sink, no `show` helper.
#[test]
fn printing_an_i64_should_call_sisu_print_int_alone() {
    let context = Context::create();
    let ir = compiled(&context, "fn main() {\n    let n = 5\n    print(n)\n}")
        .print_to_string()
        .to_string();
    assert!(ir.contains("call void @sisu_print_int("), "{ir}");
    assert!(!ir.contains("sisu_show"), "{ir}");
}

/// The text of the function `name` in `ir`, from its `define` line to its closing brace.
fn definition<'a>(ir: &'a str, name: &str) -> &'a str {
    let start = ir
        .match_indices("define ")
        .map(|(at, _)| at)
        .find(|&at| {
            let line = ir[at..].lines().next().unwrap_or_default();
            line.contains(&format!("@{name}("))
        })
        .unwrap_or_else(|| panic!("no definition of {name} in\n{ir}"));
    let end = ir[start..]
        .find("\n}\n")
        .expect("a definition ends with a brace");
    &ir[start..start + end]
}

/// A right-deep enum list prints in one frame: its component helper loops on the last link, and
/// never calls itself or another `show` helper of its own enum.
#[test]
fn printing_a_deep_enum_should_loop_instead_of_recursing() {
    let context = Context::create();
    let ir = compiled(
        &context,
        "enum List {\n    Nil\n    Cons(i64, List)\n}\nfn main() {\n    print(List.Cons(1, List.Nil))\n}",
    )
    .print_to_string()
    .to_string();
    let body = definition(&ir, "sisu_show_component.List");
    let calls = |callee: &str| {
        body.lines()
            .any(|l| l.contains("call ") && l.contains(callee))
    };
    assert!(!calls("@sisu_show_component.List("), "{body}");
    assert!(!calls("@sisu_show.List("), "{body}");
    // The helper of the type is a call of the component helper.
    assert!(
        definition(&ir, "sisu_show.List").contains("@sisu_show_component.List("),
        "{ir}"
    );
}

/// `eprint` of a compound value builds the text in a buffer sink and writes it with one
/// `sisu_eprint_str`; `print` writes through a sink over standard output, with no buffer for the
/// text.
#[test]
fn printing_a_compound_value_should_use_the_sink_of_its_stream() {
    let context = Context::create();
    let ir = compiled(&context, "fn main() {\n    print([1])\n    eprint([1])\n}")
        .print_to_string()
        .to_string();
    let main = definition(&ir, "sisu.main");
    for wanted in [
        "@sisu_show_stdout(",
        "@sisu_show_line_end(",
        "@sisu_show_buffer(",
        "@sisu_show_finish(",
        "@sisu_eprint_str(",
    ] {
        assert!(main.contains(wanted), "{wanted} in\n{main}");
    }
    assert_eq!(main.matches("@sisu_show_buffer(").count(), 1, "{main}");
    // The sink slot is the runtime's `SINK_SIZE` bytes, as six words.
    let words = abi::SINK_SIZE / 8;
    assert!(main.contains(&format!("alloca [{words} x i64]")), "{main}");
}

/// The instruction that defines `name` in `body`, without the `{name} = ` before it.
fn defining<'a>(body: &'a str, name: &str) -> &'a str {
    let head = format!("{name} = ");
    body.lines()
        .find_map(|line| line.trim_start().strip_prefix(&head))
        .unwrap_or_else(|| panic!("no definition of {name} in\n{body}"))
}

/// The value that `instruction` casts: `ptrtoint ptr %x to i64` gives `%x`.
fn cast_operand<'a>(instruction: &'a str, opcode: &str) -> &'a str {
    instruction
        .strip_prefix(opcode)
        .and_then(|rest| rest.split_whitespace().next())
        .unwrap_or_else(|| panic!("`{instruction}` is not a {opcode}"))
}

/// The two operands of `sub nuw i64 %a, %b`.
fn sub_operands(instruction: &str) -> (&str, &str) {
    instruction
        .strip_prefix("sub nuw i64 ")
        .and_then(|rest| rest.split_once(", "))
        .unwrap_or_else(|| panic!("`{instruction}` is not a `sub nuw i64`"))
}

/// The value `sub nuw i64 (ptrtoint end) (ptrtoint start)` subtracts: the `end` and the `start`
/// of the instruction that defines `name`.
fn pointer_distance<'a>(body: &'a str, name: &str) -> (&'a str, &'a str) {
    let (end, start) = sub_operands(defining(body, name));
    (
        cast_operand(defining(body, end), "ptrtoint ptr"),
        cast_operand(defining(body, start), "ptrtoint ptr"),
    )
}

/// The result and the arguments of the `nth` call of `callee` in `body`. Each argument is its
/// value, with no type and no attribute.
fn nth_call<'a>(body: &'a str, callee: &str, nth: usize) -> (&'a str, Vec<&'a str>) {
    let callee_text = format!("ptr @{callee}(");
    let marker = format!(" call {callee_text}");
    let line = body
        .lines()
        .filter(|line| line.contains(&marker))
        .nth(nth)
        .unwrap_or_else(|| panic!("no call {nth} of {callee} in\n{body}"));
    let (result, call) = line
        .trim()
        .split_once(" = ")
        .expect("a call should name its result");
    let args = call
        .split_once(&callee_text)
        .expect("the line has the marker")
        .1;
    let args = args.trim_end_matches(')');
    let values = args
        .split(", ")
        .map(|arg| arg.rsplit(' ').next().unwrap_or_default());
    (result, values.collect())
}

/// The text of `body` after its allocation call (`@sisu_alloc_small` or `@sisu_alloc_fast`),
/// and the result of that call: the new string.
fn after_alloc(body: &str) -> (&str, &str) {
    let callee = if body.contains("@sisu_alloc_small(") {
        "sisu_alloc_small"
    } else {
        "sisu_alloc_fast"
    };
    let (string, _) = nth_call(body, callee, 0);
    let rest = body
        .split_once(&format!("@{callee}("))
        .expect("the body allocates")
        .1;
    (rest, string)
}

/// A padded part between two plain parts: the start and the end of the pad both feed a writer.
#[test]
fn interpolation_should_write_each_part_at_the_end_of_the_last() {
    let context = Context::create();
    let src = "fn f(a: i64, b: i64) -> string {\n    \"{a}{b:>4}{a}\"\n}\nfn main() {}";
    let ir = compiled(&context, src).print_to_string().to_string();
    let f = definition(&ir, "sisu.f");
    let (after, string) = after_alloc(f);
    // (1) The writers and the pad return a pointer.
    assert_eq!(f.matches("call ptr @sisu_write_int(").count(), 3, "{f}");
    assert_eq!(f.matches("call ptr @sisu_pad(").count(), 1, "{f}");
    let (first, first_args) = nth_call(f, "sisu_write_int", 0);
    let (second, second_args) = nth_call(f, "sisu_write_int", 1);
    let (padded, pad_args) = nth_call(f, "sisu_pad", 0);
    let (_, third_args) = nth_call(f, "sisu_write_int", 2);
    // (2) The first part is written at the bytes field of the new string.
    let bytes = first_args[1];
    let field = defining(f, bytes);
    assert!(
        field.starts_with("getelementptr inbounds nuw")
            && field.ends_with(&format!("ptr {string}, i32 0, i32 {}", layout::BYTES)),
        "{bytes} = {field}"
    );
    // (3) The second part starts at the end of the first.
    assert_eq!(second_args[1], first, "{f}");
    // (4) The pad works on the text of the second part.
    assert_eq!(pad_args[0], second_args[1], "{f}");
    // (5) The pad gets the length of that text: the end of the writer less its start.
    assert_eq!(
        pointer_distance(f, pad_args[1]),
        (second, second_args[1]),
        "{f}"
    );
    // (6) The third part starts at the end of the pad.
    assert_eq!(third_args[1], padded, "{f}");
    // (7) No instruction adds a length, or steps from the start of the bytes.
    assert!(!after.contains("add nuw i64"), "{f}");
    assert!(!after.contains("getelementptr inbounds i8"), "{f}");
}

/// Two string parts, one padded, then a number: a copy, a pad and a writer chain by their ends.
#[test]
fn interpolation_should_copy_a_string_part_with_sisu_write_str() {
    let context = Context::create();
    let src =
        "fn f(s: string, t: string, a: i64) -> string {\n    \"{s}{t:>3}{a}\"\n}\nfn main() {}";
    let module = compiled(&context, src);
    let ir = module.print_to_string().to_string();
    // (1) The module declares the function.
    assert!(
        ir.contains("declare ptr @sisu_write_str(ptr, i64, ptr)"),
        "{ir}"
    );
    let f = definition(&ir, "sisu.f");
    let (after, string) = after_alloc(f);
    let (first, first_args) = nth_call(f, "sisu_write_str", 0);
    let (second, second_args) = nth_call(f, "sisu_write_str", 1);
    let (padded, pad_args) = nth_call(f, "sisu_pad", 0);
    let (last, int_args) = nth_call(f, "sisu_write_int", 0);
    // (2) The first part is written at the bytes field of the new string.
    let bytes = first_args[2];
    let field = defining(f, bytes);
    assert!(
        field.starts_with("getelementptr inbounds nuw")
            && field.ends_with(&format!("ptr {string}, i32 0, i32 {}", layout::BYTES)),
        "{bytes} = {field}"
    );
    // (3) The second part starts at the end of the first.
    assert_eq!(second_args[2], first, "{f}");
    // (4) The pad works on the text of the second part.
    assert_eq!(pad_args[0], second_args[2], "{f}");
    assert_eq!(
        pointer_distance(f, pad_args[1]),
        (second, second_args[2]),
        "{f}"
    );
    // (5) The third part starts at the end of the pad.
    assert_eq!(int_args[1], padded, "{f}");
    // (6) No copy, no added length and no step from the start of the bytes.
    assert!(!after.contains("@llvm.memcpy"), "{f}");
    assert!(!after.contains("add nuw i64"), "{f}");
    assert!(!after.contains("getelementptr inbounds i8"), "{f}");
    // (7) The stored length is the end of the last part less the start of the bytes.
    let stored = after
        .lines()
        .rev()
        .find_map(|line| line.trim().strip_prefix("store i64 "))
        .and_then(|rest| rest.split_once(", "))
        .expect("the body should store the length");
    assert_eq!(pointer_distance(f, stored.0), (last, bytes), "{f}");
}

/// An interpolation with a compound part writes every part through one buffer sink, which is the
/// result string, and pads a part from its mark; one with only text and numbers keeps the block
/// of known size and never touches a sink.
#[test]
fn interpolating_a_compound_part_should_use_one_buffer_sink() {
    let context = Context::create();
    let enum_part = "enum E {\n    A\n    B(E)\n}\nfn f(e: E, n: i64, x: f64) -> string {\n    \"{n}{e:>8}{x:.2}\"\n}\nfn main() {\n    print(f(E.B(E.A), 1, 2.5))\n}";
    let ir = compiled(&context, enum_part).print_to_string().to_string();
    let f = definition(&ir, "sisu.f");
    for wanted in [
        "@sisu_show_buffer(",
        "@sisu_show_int(",
        "@sisu_show_mark(",
        "@sisu_show_pad(",
        "@sisu_show_f64_fixed(",
        "@sisu_show_finish(",
    ] {
        assert!(f.contains(wanted), "{wanted} in\n{f}");
    }
    assert_eq!(f.matches("@sisu_show_buffer(").count(), 1, "{f}");
    assert_eq!(f.matches("@sisu_show_mark(").count(), 1, "{f}");
    assert!(!f.contains("@sisu_alloc("), "the sink makes the block: {f}");
    let plain = "fn f(s: string, n: i64) -> string {\n    \"{s}{n:>4}\"\n}\nfn main() {\n    print(f(\"a\", 1))\n}";
    let ir = compiled(&context, plain).print_to_string().to_string();
    let f = definition(&ir, "sisu.f");
    assert!(f.contains("@sisu_write_int("), "{f}");
    assert!(!f.contains("@sisu_show_"), "{f}");
}

/// A `#` part whose type makes a group is written through a pretty sink over the buffer sink.
/// The sink is started and finished once.
/// A `#` part whose type writes one piece emits the IR of the same part with no `#`.
/// That holds for a concrete type and for the argument of a type parameter.
/// An array part beside it makes every interpolation go through a sink.
#[test]
fn a_hash_part_should_use_a_pretty_sink_only_when_its_type_makes_a_group() {
    let context = Context::create();
    let ir_of = |src: &str, name: &str| {
        let ir = compiled(&context, src).print_to_string().to_string();
        definition(&ir, name).to_owned()
    };
    // (row, declarations, parameter type, argument, whether a group is laid out)
    for (row, decls, ty, arg, grouped) in [
        ("an `i64`", "", "i64", "1", false),
        ("an array", "", "[i64]", "[1]", true),
        (
            "an enum",
            "enum E {\n    A\n    B(E)\n}\n",
            "E",
            "E.B(E.A)",
            true,
        ),
    ] {
        for generic in [false, true] {
            let (params, name) = if generic {
                ("<T>", format!("\"sisu.f<{ty}>\""))
            } else {
                ("", "sisu.f".to_owned())
            };
            let param = if generic { "T" } else { ty };
            let src = |spec: &str| {
                format!(
                    "{decls}fn f{params}(x: {param}, ys: [i64]) -> string {{\n    \"[{{x{spec}}}]{{ys}}\"\n}}\nfn main() {{\n    print(f({arg}, [1]))\n}}"
                )
            };
            let (hashed, flat) = (ir_of(&src(":#"), &name), ir_of(&src(""), &name));
            let row = format!("{row}, generic: {generic}");
            if grouped {
                assert_eq!(
                    hashed.matches("@sisu_show_pretty(").count(),
                    1,
                    "{row}: {hashed}"
                );
                assert_eq!(
                    hashed.matches("@sisu_show_pretty_finish(").count(),
                    1,
                    "{row}: {hashed}"
                );
                assert!(!flat.contains("@sisu_show_pretty"), "{row}: {flat}");
            } else {
                assert_eq!(hashed, flat, "{row}");
            }
        }
    }
}

/// The number of calls of `sisu_show_*` functions that printing `[x]` emits, for an `x` of a
/// `char` under `layers` optionals that holds `None` in the outermost.
fn show_calls_of_nested_optionals(layers: usize) -> usize {
    let src = format!(
        "fn f(x: char{}) {{\n    print([x])\n}}\nfn main() {{\n    f(None)\n}}\n",
        "?".repeat(layers)
    );
    let context = Context::create();
    let ir = compiled(&context, &src).print_to_string().to_string();
    ir.lines()
        .filter(|line| line.contains(" call ") && line.contains("@sisu_show_"))
        .count()
}

/// Printing an optional of `n` layers writes the `Some(` and `)` of a `None` under `k` `Some`s
/// with one rendering for every `k`, so the calls emitted grow with `n` and not with its square.
#[test]
fn printing_nested_optionals_should_emit_calls_in_linear_number() {
    let calls = show_calls_of_nested_optionals;
    assert_near_linear(calls(20), calls(40), calls(60));
}

/// The calls that printing `[x]` emits for a `char` under 20 optionals: three for each layer (the
/// loop of `Some(`, `None` and the loop of `)`) and four others, so that a change in the
/// rendering of a `None` shows as a different count.
#[test]
fn printing_twenty_nested_optionals_should_emit_three_calls_for_each_layer() {
    assert_eq!(show_calls_of_nested_optionals(20), 3 * 20 + 4);
}

/// The attribute group line of the declaration of `name` in `ir`.
fn attributes<'a>(ir: &'a str, name: &str) -> &'a str {
    let declaration = ir
        .lines()
        .find(|line| line.starts_with("declare ") && line.contains(&format!("@{name}(")))
        .unwrap_or_else(|| panic!("no declaration of {name} in\n{ir}"));
    let (_, group) = declaration
        .rsplit_once(" #")
        .unwrap_or_else(|| panic!("{declaration:?} has no attribute group"));
    ir.lines()
        .find(|line| line.starts_with(&format!("attributes #{group} = ")))
        .unwrap_or_else(|| panic!("no attribute group #{group} in\n{ir}"))
}

/// `sisu_words_count` only reads the string it is given; `sisu_words_scan` and `sisu_word_next`
/// also write span outputs. None unwinds, and none is declared when no `words()` is called.
#[test]
fn words_declarations_should_carry_memory_effects() {
    let context = Context::create();
    let ir = compiled(
        &context,
        "fn main() {\n    let a = \"a b\".words()\n    let n = \"c d\".words().len()\n}",
    )
    .print_to_string()
    .to_string();
    for (name, memory) in [
        ("sisu_words_count", "memory(argmem: read)"),
        ("sisu_words_scan", "memory(argmem: readwrite)"),
        ("sisu_word_next", "memory(argmem: readwrite)"),
    ] {
        let attributes = attributes(&ir, name);
        for wanted in ["nounwind", memory] {
            assert!(attributes.contains(wanted), "{name}: {attributes}");
        }
    }
    let plain = compiled(&context, "fn main() {}")
        .print_to_string()
        .to_string();
    assert!(!plain.contains("sisu_word"), "{plain}");
}

#[test]
fn words_should_slice_source_block_without_copying_each_word() {
    let context = Context::create();
    let ir = compiled(
        &context,
        "fn main() {\n    let ws = (\"a \" + \"b\").words()\n    print(ws.len())\n}",
    )
    .print_to_string()
    .to_string();
    let body = function_body(&ir, "define internal { ptr, ptr, i64 } @sisu_words(");
    assert!(body.contains("call i64 @sisu_words_scan("), "{body}");
    assert!(body.contains("call i64 @sisu_word_next("), "{body}");
    assert!(
        !body.contains("llvm.memcpy"),
        "`@sisu_words` should slice the receiver block instead of copying each word:\n{body}"
    );
    // Only one allocation for the result `[string]` array, none per word.
    assert_eq!(
        body.matches("@sisu_alloc_fast(").count() + body.matches("@sisu_alloc(").count(),
        1,
        "expected one array allocation in `@sisu_words`:\n{body}"
    );
}

#[test]
fn string_equality_should_call_memcmp_and_fold_small_literals_at_o2() {
    let source = "fn main() {\n    let s = read_line() ?? \"\"\n    print(s == \"INFO\")\n}\n";
    let context = Context::create();
    let raw = compiled(&context, source).print_to_string().to_string();
    let eq_body = function_body(&raw, "define internal i1 @sisu_rc.eq.string(");
    assert!(eq_body.contains("call i32 @memcmp("), "{eq_body}");
    assert!(!eq_body.contains("@sisu_str_compare("), "{eq_body}");

    let o2 = optimized_at(&context, source, OptLevel::O2)
        .print_to_string()
        .to_string();
    assert!(
        !o2.contains("@memcmp(") && !o2.contains("@bcmp(") && !o2.contains("@sisu_str_compare("),
        "4-byte literal equality should fold without a library call at -O2:\n{o2}"
    );
}

#[test]
fn words_helper_should_stay_out_of_line_in_recursive_callers() {
    let source = "fn f(n: i64, s: string) -> i64 {\n    if n == 0 {\n        return 0\n    }\n    let ws = s.words()\n    ws.len() + f(n - 1, s)\n}\nfn main() {\n    print(f((read_line() ?? \"\").len(), \"a b\"))\n}\n";
    let context = Context::create();
    let o2 = optimized_at(&context, source, OptLevel::O2)
        .print_to_string()
        .to_string();
    let body = function_body(&o2, "define internal fastcc i64 @sisu.f(");
    assert!(
        !body.contains("alloca [32 x i64]"),
        "`@sisu_words` should not inline its stack span buffer into a recursive caller:\n{body}"
    );
    assert!(
        body.contains("@sisu_words("),
        "`@sisu.f` should call `@sisu_words` out of line:\n{body}"
    );
}

/// `s.words().len()` is one `sisu_words_count` call: no `[string]` is built, so `@sisu_words` is
/// not called. A `[string]` kept in a local calls `@sisu_words`.
#[test]
fn len_of_words_should_only_count() {
    let context = Context::create();
    let ir = compiled(
        &context,
        "fn main() {\n    let n = (\"a \" + \"b\").words().len()\n}",
    )
    .print_to_string()
    .to_string();
    assert!(ir.contains("call i64 @sisu_words_count("), "{ir}");
    assert!(!ir.contains("@sisu_words("), "{ir}");
    assert!(!ir.contains("sisu_word_next"), "{ir}");
    let kept = compiled(
        &context,
        "fn main() {\n    let ws = (\"a \" + \"b\").words()\n    let n = ws.len()\n}",
    )
    .print_to_string()
    .to_string();
    assert!(
        kept.contains("call { ptr, ptr, i64 } @sisu_words("),
        "{kept}"
    );
}

/// `sisu_read_line` never unwinds, and carries no `memory` attribute: the call overwrites the
/// line an earlier call returned, so LLVM must not move a read of those bytes past it. It may
/// exit (a failed read panics), so it is not `willreturn` either.
#[test]
fn read_line_declaration_has_no_memory_attribute() {
    let context = Context::create();
    let ir = compiled(
        &context,
        "fn main() {\n    let a = read_line()\n    let b = read_line()\n}",
    )
    .print_to_string()
    .to_string();
    let attributes = attributes(&ir, "sisu_read_line");
    assert!(attributes.contains("nounwind"), "{attributes}");
    assert!(!attributes.contains("memory("), "{attributes}");
    assert!(!attributes.contains("willreturn"), "{attributes}");
}

/// `sisu_args_len` reads no memory. `sisu_arg` has no `memory` attribute, for
/// `sisu_read_line`'s reason: a call can overwrite the bytes an earlier call returned. Neither
/// unwinds, and neither is declared when `main` takes no `args`.
#[test]
fn args_declarations_carry_memory_effects() {
    let context = Context::create();
    let ir = compiled(&context, "fn main(args: [string]) {}")
        .print_to_string()
        .to_string();
    let attributes_len = attributes(&ir, "sisu_args_len");
    for wanted in ["nounwind", "memory(none)"] {
        assert!(attributes_len.contains(wanted), "{attributes_len}");
    }
    let attributes_arg = attributes(&ir, "sisu_arg");
    assert!(attributes_arg.contains("nounwind"), "{attributes_arg}");
    assert!(!attributes_arg.contains("memory("), "{attributes_arg}");
    let plain = compiled(&context, "fn main() {}")
        .print_to_string()
        .to_string();
    assert!(!plain.contains("sisu_arg"), "{plain}");
}

/// `xs.len()` on a local neither retains nor releases the base: the local keeps it alive.
#[test]
fn len_and_field_of_a_local_should_skip_the_base_count() {
    let context = Context::create();
    let ir = compiled(
        &context,
        "fn len(xs: [i64]) -> [i64] {\n    print(xs.len() + xs.len())\n    xs\n}\nfn main() {}",
    )
    .print_to_string()
    .to_string();
    let body = function_body(&ir, "define internal { ptr, ptr, i64 } @sisu.len(ptr");
    let (before, _) = body
        .split_once("call void @sisu_print_int(")
        .unwrap_or_else(|| panic!("no print in\n{body}"));
    for unwanted in ["@sisu_rc.retain(", "@\"sisu_rc.release.[i64]\"("] {
        assert!(
            !before.contains(unwanted),
            "{unwanted:?} before the print in\n{body}"
        );
    }
}

/// A base that is not a local is still released after `len`.
#[test]
fn len_of_a_value_should_release_the_base() {
    let context = Context::create();
    let ir = compiled(
        &context,
        "fn make() -> [i64] { [1] }\nfn len() -> i64 { make().len() }\nfn main() {}",
    )
    .print_to_string()
    .to_string();
    let release = "@\"sisu_rc.release.[i64]\"(";
    let body = function_body(&ir, "define internal i64 @sisu.len()");
    assert!(body.contains(release), "no {release:?} in\n{body}");
}

/// The instructions of `function`'s entry block, in order.
fn entry_instructions(function: FunctionValue<'_>) -> Vec<InstructionValue<'_>> {
    let first = function
        .get_first_basic_block()
        .and_then(BasicBlock::get_first_instruction);
    std::iter::successors(first, |i| i.get_next_instruction()).collect()
}

/// Every instruction of `function`, block by block, in order.
fn instructions(function: FunctionValue<'_>) -> Vec<InstructionValue<'_>> {
    function
        .get_basic_block_iter()
        .flat_map(|block| {
            std::iter::successors(block.get_first_instruction(), |i| i.get_next_instruction())
        })
        .collect()
}

/// Where `value` came from through the slots of locals in `code`, straight-line instructions in
/// order: while it is a load of an `alloca`, the value of the last store into that slot before
/// the load.
fn stored_origin<'ctx>(
    code: &[InstructionValue<'ctx>],
    value: BasicValueEnum<'ctx>,
) -> BasicValueEnum<'ctx> {
    stored_trail(code, value).0
}

/// `stored_origin`, with the last slot that it went through: the one whose store gave the
/// origin.
fn stored_trail<'ctx>(
    code: &[InstructionValue<'ctx>],
    mut value: BasicValueEnum<'ctx>,
) -> (BasicValueEnum<'ctx>, Option<InstructionValue<'ctx>>) {
    let mut last_slot = None;
    while let Some(load) = value.as_instruction_value().filter(|i| {
        i.get_opcode() == InstructionOpcode::Load
            && operand_of(*i, 0)
                .into_pointer_value()
                .as_instruction()
                .is_some_and(|slot| slot.get_opcode() == InstructionOpcode::Alloca)
    }) {
        let slot = operand_of(load, 0);
        last_slot = slot.into_pointer_value().as_instruction();
        let before = code
            .iter()
            .position(|i| *i == load)
            .expect("the load should be among the instructions");
        let store = code[..before]
            .iter()
            .rev()
            .find(|i| i.get_opcode() == InstructionOpcode::Store && operand_of(**i, 1) == slot)
            .expect("a slot should be stored before it is loaded");
        value = operand_of(*store, 0);
    }
    (value, last_slot)
}

/// Operand `n` of `instruction`, which should be a value, not a block.
fn operand_of(instruction: InstructionValue<'_>, n: u32) -> BasicValueEnum<'_> {
    let Some(Operand::Value(value)) = instruction.get_operand(n) else {
        panic!("operand {n} of {instruction:?} should be a value")
    };
    value
}

/// The instruction whose result is pointer operand `n` of `instruction`.
fn address_of(instruction: InstructionValue<'_>, n: u32) -> InstructionValue<'_> {
    operand_of(instruction, n)
        .into_pointer_value()
        .as_instruction()
        .expect("the pointer should be an instruction's result")
}

/// `binary` takes `&&` and `||` as the eager `and` and `or` of two computed `bool`s, which
/// is what a range pattern's test is in mir: no branch, no second block.
#[test]
fn binary_should_take_and_and_or_as_the_eager_operations_of_two_computed_bools() {
    let context = Context::create();
    let src = "fn main() {}";
    let (program, diagnostics) = check_alone(&parse_ok(src), src, &[]);
    let program = program.unwrap_or_else(|| panic!("{diagnostics:?}"));
    let program = crate::mono::instantiate(program).unwrap_or_else(|found| panic!("{found:?}"));
    let machine = target_machine(OptLevel::O0).expect("the host is a target");
    let mir = mir::build(&program);
    let analyses = Analyses::new(&program, &mir, src);
    let unit = Unit::whole(mir.functions.len());
    let codegen = Codegen::new(
        &context,
        &program,
        &mir,
        &analyses,
        &unit,
        "test.sisu",
        src,
        &machine,
        OptLevel::O0,
        false,
    );
    let bool_type = context.bool_type();
    let fn_type = bool_type.fn_type(&[bool_type.into(), bool_type.into()], false);
    let function = codegen.module.add_function("both", fn_type, None);
    codegen
        .builder
        .position_at_end(context.append_basic_block(function, "entry"));
    let param = |n| {
        function
            .get_nth_param(n)
            .expect("the function should have two parameters")
    };
    let span = Span::new(0, 0);
    let both = codegen.binary(BinaryOp::And, Type::BOOL, param(0), param(1), span);
    let either = codegen.binary(BinaryOp::Or, Type::BOOL, both, param(1), span);
    codegen
        .builder
        .build_return(Some(&either))
        .expect(POSITIONED);
    let instructions = entry_instructions(function);
    let opcodes: Vec<_> = instructions.iter().map(|i| i.get_opcode()).collect();
    assert_eq!(
        opcodes,
        [
            InstructionOpcode::And,
            InstructionOpcode::Or,
            InstructionOpcode::Return
        ]
    );
    let [and, or, ret] = instructions[..] else {
        unreachable!("the opcodes should have three entries")
    };
    assert_eq!(
        [operand_of(and, 0), operand_of(and, 1)],
        [param(0), param(1)]
    );
    assert_eq!([operand_of(or, 0), operand_of(or, 1)], [both, param(1)]);
    assert_eq!(operand_of(ret, 0), either);
}

/// The length of a string and of an array is the third word of its value: `s.len()` and `a.len()`
/// read it with no load, whatever the value is made of.
///
/// ```text
/// GIVEN a function that adds the lengths of a string and of an array
/// WHEN its slots become values
/// THEN it loads nothing, and its sum adds the third word of the string to that of the array
/// ```
#[test]
fn len_should_read_the_length_word_of_a_string_and_an_array_with_no_load() {
    let context = Context::create();
    let module = optimized_at(
        &context,
        "fn size(s: string, a: [i64]) -> i64 {\n    s.len() + a.len()\n}\nfn main() {}",
        OptLevel::O0,
    );
    let function = module
        .get_function("sisu.size")
        .expect("the module should define `size`");
    let code = instructions(function);
    let ir = module.print_to_string().to_string();
    assert!(
        code.iter()
            .all(|i| i.get_opcode() != InstructionOpcode::Load),
        "{ir}"
    );
    let sum = code
        .iter()
        .find(|i| {
            CallSiteValue::try_from(**i)
                .ok()
                .and_then(CallSiteValue::get_called_fn_value)
                .is_some_and(|f| f.get_name().to_string_lossy().starts_with("llvm.sadd"))
        })
        .unwrap_or_else(|| panic!("no checked add in\n{ir}"));
    // A string and an array pass as three scalars each: `s` as parameters 0 to 2, `a` as 3 to 5.
    // Each operand is the third word of its own value, so parameter 2 and parameter 5, one each.
    let param = |n| {
        function
            .get_nth_param(n)
            .expect("`size` should have six parameters")
    };
    let sources: Vec<_> = (0..2)
        .map(|n| {
            let word = operand_of(*sum, n)
                .as_instruction_value()
                .filter(|word| word.get_opcode() == InstructionOpcode::ExtractValue)
                .unwrap_or_else(|| panic!("operand {n} should be a word of a value in\n{ir}"));
            assert_eq!(
                word.get_indices(),
                [2],
                "operand {n} should be the third word in\n{ir}"
            );
            put_at(operand_of(word, 0), 2)
        })
        .collect();
    assert!(
        sources == [param(2), param(5)] || sources == [param(5), param(2)],
        "the operands should come from `s` and from `a`, not twice from one in\n{ir}"
    );
}

/// Element `index` of the aggregate `value`, followed back through its `insertvalue` chain to the
/// value that was put there; `value` itself when the chain does not reach it.
fn put_at(value: BasicValueEnum<'_>, index: u32) -> BasicValueEnum<'_> {
    let mut at = value;
    while let Some(put) = at
        .as_instruction_value()
        .filter(|i| i.get_opcode() == InstructionOpcode::InsertValue)
    {
        if put.get_indices() == [index] {
            return operand_of(put, 1);
        }
        at = operand_of(put, 0);
    }
    value
}

/// `words()` of a string that is not a local releases it, once the words are copied out; of a
/// local it leaves the string to its owner.
#[test]
fn words_should_release_a_base_that_is_not_a_local() {
    let context = Context::create();
    let ir = compiled(
        &context,
        "fn make() -> string { \"a \" + \"b\" }\nfn value() -> [string] { make().words() }\n\
         fn local() -> i64 {\n    let s = make()\n    let ws = s.words()\n    s.len()\n}\nfn main() {}",
    )
    .print_to_string()
    .to_string();
    let value = function_body(&ir, "define internal { ptr, ptr, i64 } @sisu.value()");
    let local = function_body(&ir, "define internal i64 @sisu.local()");
    let release = "@sisu_rc.release.string(";
    assert_eq!(value.matches(release).count(), 1, "{value}");
    // The local's one release is its scope end: `words()` itself released nothing.
    assert_eq!(local.matches(release).count(), 1, "{local}");
}

/// A base that is not a local is released, after the element is loaded.
#[test]
fn general_path_releases_base() {
    let context = Context::create();
    let module = compiled(
        &context,
        "fn make() -> [i64] { [1] }\nfn f() -> i64 { make()[0] }\nfn main() {}",
    );
    let ir = module.print_to_string().to_string();
    let f = module
        .get_function("sisu.f")
        .expect("the module should define `f`");
    let all = instructions(f);
    let ret = all
        .iter()
        .find(|i| i.get_opcode() == InstructionOpcode::Return)
        .unwrap_or_else(|| panic!("no `ret` in\n{ir}"));
    // `f` returns the element it loaded, through its locals' slots.
    let element = stored_origin(&all, operand_of(*ret, 0))
        .as_instruction_value()
        .unwrap_or_else(|| panic!("`f` should return a loaded value in\n{ir}"));
    assert_eq!(
        address_of(element, 0).get_opcode(),
        InstructionOpcode::GetElementPtr,
        "{ir}"
    );
    let at = |wanted: &dyn Fn(&InstructionValue<'_>) -> bool| all.iter().position(wanted);
    let load = at(&|i| *i == element);
    let release = at(&|i| {
        i.get_opcode() == InstructionOpcode::Call
            && i.print_to_string()
                .to_string()
                .contains("@\"sisu_rc.release.[i64]\"(")
    })
    .unwrap_or_else(|| panic!("no release of the base in\n{ir}"));
    assert!(load.is_some_and(|load| load < release), "{ir}");
}

/// An index built only from whitelisted nodes reads the base in place. In `moved` the index's read
/// of `ys` is its last use, which the ownership pass makes a move, and `xs` is still read in
/// place: `base_borrowed_when_the_sibling_moves_another_local` (`mir/tests/lower.rs`) covers that
/// rule.
#[test]
fn fast_path_should_follow_the_index_whitelist() {
    let context = Context::create();
    let ir = compiled(
        &context,
        "struct O {\n    n: i64\n}\n\
         fn unary(xs: [i64], i: i64) -> [i64] {\n    print(xs[-i + 1])\n    xs\n}\n\
         fn convert(xs: [i64], b: u8) -> [i64] {\n    print(xs[i64(b)])\n    xs\n}\n\
         fn field(xs: [i64], o: O) -> [i64] {\n    print(xs[o.n])\n    print(o.n)\n    xs\n}\n\
         fn length(xs: [i64], ys: [bool]) -> [i64] {\n    print(xs[ys.len()])\n    print(ys.len())\n    xs\n}\n\
         fn moved(xs: [i64]) -> [i64] {\n    let ys = [true]\n    print(xs[ys.len()])\n    xs\n}\nfn main() {}",
    )
    .print_to_string()
    .to_string();
    for (name, fast) in [
        ("unary", true),
        ("convert", true),
        ("field", true),
        ("length", true),
        ("moved", true),
    ] {
        let body = function_body(&ir, &format!("@sisu.{name}("));
        let (before, _) = body
            .split_once("call void @sisu_print_int(")
            .unwrap_or_else(|| panic!("no print in\n{body}"));
        let released = before.contains("@\"sisu_rc.release.[i64]\"(");
        assert_eq!(released, !fast, "{name}:\n{body}");
    }
}

/// An element write checks the index before `unique` copies the array, so an
/// out-of-bounds write copies nothing, and stores the value into the unique array.
#[test]
fn write_should_check_bounds_before_unique() {
    let context = Context::create();
    let ir = compiled(
        &context,
        "fn f(xs: [i64]) -> [i64] {\n    let mut ys = xs\n    ys[0] = 1\n    ys\n}\nfn main() {}",
    )
    .print_to_string()
    .to_string();
    let body = function_body(&ir, "@sisu.f(");
    let lines: Vec<&str> = body.lines().map(str::trim).collect();
    let find = |wanted: &dyn Fn(&str) -> bool, what: &str| {
        instruction(&lines, wanted)
            .unwrap_or_else(|| panic!("no {what} in\n{body}"))
            .0
    };
    // `check_bounds` panics when `index sge len` for non-negative constant `0`.
    let bounds = find(&|t| t.starts_with("icmp sge i64 0, "), "bounds check");
    let unique = lines
        .iter()
        .position(|l| l.starts_with("call void @\"sisu_rc.unique.[i64]\"(ptr "))
        .unwrap_or_else(|| panic!("no `unique` call in\n{body}"));
    let store = lines
        .iter()
        .position(|l| l.starts_with("store i64 1, ptr "))
        .unwrap_or_else(|| panic!("no store of 1 in\n{body}"));
    assert!([bounds, unique, store].is_sorted(), "{body}");
}

/// The `%` values that the instruction text `text` reads.
fn operands(text: &str) -> impl Iterator<Item = &str> {
    text.split([' ', ',', '(', ')'])
        .filter(|token| token.starts_with('%'))
}

/// The parameters of the function whose text is `body`, as `function_body` gives it: the `%`
/// values in its first line, which still holds the parameters.
fn parameters(body: &str) -> Vec<&str> {
    operands(body.lines().next().unwrap_or_default()).collect()
}

/// The instruction that defines `value` in `lines`, without its `<value> = `.
fn defined_by<'a>(lines: &[&'a str], value: &str) -> Option<&'a str> {
    let prefix = format!("{value} = ");
    lines.iter().find_map(|line| line.strip_prefix(&prefix))
}

/// The operands of the instruction `text` (`insertvalue`, `extractvalue`), after the aggregate
/// type: `"insertvalue {ptr, i64} %v, i64 %n, 1"` gives `["%v", "i64 %n", "1"]`.
fn after_type(text: &str) -> Vec<&str> {
    text.split_once("} ")
        .map_or(Vec::new(), |(_, rest)| rest.split(", ").collect())
}

/// Element `index` of the aggregate `value`, followed back through the `insertvalue` chain of
/// `lines` to the value that was put there; `value` itself when the chain does not reach it.
fn element<'a>(lines: &[&'a str], value: &'a str, index: &str) -> &'a str {
    let mut at = value;
    while let Some(text) = defined_by(lines, at).filter(|t| t.starts_with("insertvalue ")) {
        let [base, put, position] = after_type(text)[..] else {
            break;
        };
        if position == index {
            return put.rsplit(' ').next().unwrap_or(put);
        }
        at = base;
    }
    value
}

/// The scalar `value`, with an `extractvalue` of a built aggregate replaced by the value that
/// was put in: the parameter of a function that a value of three words came from.
fn source<'a>(lines: &[&'a str], value: &'a str) -> &'a str {
    match defined_by(lines, value).filter(|t| t.starts_with("extractvalue ")) {
        Some(text) => match after_type(text)[..] {
            [aggregate, index] => source(lines, element(lines, aggregate, index)),
            _ => value,
        },
        None => value,
    }
}

/// The pairs of values (by `source`) that `icmp eq` compares in the `and` tree that makes the
/// condition `cond`.
fn compared_pairs<'a>(lines: &[&'a str], cond: &'a str) -> Vec<(&'a str, &'a str)> {
    let Some(text) = defined_by(lines, cond) else {
        return Vec::new();
    };
    let [first, second] = operands(text).collect::<Vec<_>>()[..] else {
        return Vec::new();
    };
    if text.starts_with("and ") {
        let mut pairs = compared_pairs(lines, first);
        pairs.extend(compared_pairs(lines, second));
        pairs
    } else if text.starts_with("icmp eq ") {
        vec![(source(lines, first), source(lines, second))]
    } else {
        Vec::new()
    }
}

/// The slot where `lines`, the trimmed lines of a function, store the value built from `root`: a
/// parameter, or the result of a call. It follows the `insertvalue`s that read `root`, or a value
/// built on it, to the `store`.
fn slot_of_built<'a>(lines: &[&'a str], root: &str) -> &'a str {
    let mut built = vec![root];
    for line in lines {
        let Some((value, text)) = line.split_once(" = ") else {
            continue;
        };
        if text.starts_with("insertvalue ") && operands(text).any(|o| built.contains(&o)) {
            built.push(value);
        }
    }
    lines
        .iter()
        .copied()
        .find_map(|line| {
            let (stored, slot) = line.strip_prefix("store ")?.rsplit_once(", ptr ")?;
            let value = stored.rsplit(' ').next()?;
            built
                .contains(&value)
                .then(|| slot.split(',').next())
                .flatten()
        })
        .unwrap_or_else(|| panic!("no store of a value built from {root} in\n{lines:#?}"))
}

/// The slot of the first parameter of the function whose text is `body`.
fn first_parameter_slot(body: &str) -> &str {
    let first = parameters(body)
        .first()
        .copied()
        .unwrap_or_else(|| panic!("no parameter in\n{body}"));
    let lines: Vec<&str> = body.lines().map(str::trim).collect();
    slot_of_built(&lines, first)
}

/// `Move` takes the local's reference and leaves `null` in its slot only where a conditional
/// release reads the slot (or under the RC checks, which test it): `xs` has no `release?`, so
/// the plain build stores nothing.
#[test]
fn move_should_store_null_only_for_a_flag() {
    let context = Context::create();
    let src = "fn f(xs: [i64]) -> [i64] { xs }\nfn main() {}";
    for (rc_checks, stores) in [(false, false), (true, true)] {
        let ir = compiled_with(&context, src, rc_checks)
            .print_to_string()
            .to_string();
        let body = function_body(&ir, "@sisu.f(");
        let slot = first_parameter_slot(body);
        assert_eq!(
            body.contains(&format!(
                "store {{ ptr, ptr, i64 }} zeroinitializer, ptr {slot},"
            )),
            stores,
            "{body}"
        );
    }
}

/// `xs` is moved on one branch and released at the join by a `release?`, which reads the zero
/// that the move left: the plain build keeps the store.
#[test]
fn conditional_release_should_keep_the_null_store() {
    let context = Context::create();
    let ir = compiled(
        &context,
        "struct Owned: NoCopy {\n    items: [i64]\n}\nfn keep(move p: Owned) {\n    let kept = move p\n}\nfn f(move xs: Owned, c: bool) {\n    if c {\n        keep(move xs)\n    }\n}\nfn main() {}",
    )
    .print_to_string()
    .to_string();
    let body = function_body(&ir, "@sisu.f(");
    let lines: Vec<&str> = body.lines().map(str::trim).collect();
    let param = parameters(body)
        .into_iter()
        .find(|token| !token.starts_with("%sisu."))
        .unwrap_or_else(|| panic!("no parameter in\n{body}"));
    let slot = slot_of_built(&lines, param);
    assert!(
        body.contains(&format!("store %sisu.Owned zeroinitializer, ptr {slot},")),
        "{body}"
    );
}

/// A static `release s` tests its slot under the RC checks: a null slot is a read after a move,
/// kind 2, and the test comes before the release helper's call. The plain build has no check.
#[test]
fn static_release_should_check_its_slot_under_rc_checks() {
    let context = Context::create();
    let src = "fn name() -> string { \"n\" }\nfn f() {\n    let s = name()\n}\nfn main() {}";
    let plain = compiled(&context, src).print_to_string().to_string();
    let body = function_body(&plain, "@sisu.f(");
    assert!(!body.contains("@sisu_rc_fault"), "{body}");
    let checked = compiled_with(&context, src, true)
        .print_to_string()
        .to_string();
    let body = function_body(&checked, "@sisu.f(");
    let lines: Vec<&str> = body.lines().map(str::trim).collect();
    let release_at = lines
        .iter()
        .position(|l| l.starts_with("call void @sisu_rc.release.string("))
        .unwrap_or_else(|| panic!("no release in\n{body}"));
    // `s`'s slot is where the call to `name` stores its result.
    let (slot_ty, _) = moved_slot(Type::STRING);
    let (_, value, _) = instruction(&lines, &|t| {
        t.starts_with(&format!("call {slot_ty} @sisu.name("))
    })
    .unwrap_or_else(|| panic!("no call to name in\n{body}"));
    let slot = slot_of_built(&lines, value);
    let (_, _, null) = null_test(&lines, (slot, slot_ty), body);
    let branch_at = assert_faults_on(&lines, null, 2, body);
    assert!(branch_at < release_at, "{body}");
}

/// `.config/nextest.toml` kills this test after 2 s (4 s in the `ci` profile), matching it by
/// name: a rename must update the override there. Each `+=` is an overflow panic site. Codegen
/// once found a site's line and column from the start of the text, or built a line index for each
/// site. Both are quadratic in the number of sites. No step counter sees such a new scan. At
/// `opt-level = 1` the run alone takes 0.24 s, at a load average of 41 to 53. With a line index
/// for each site it takes 6.8 s, at a load average of 24 to 30. The scan from the start was not
/// measured at `opt-level = 1`.
#[test]
fn many_panic_sites_should_compile_in_linear_time() {
    let src = format!(
        "fn main() {{\n    let mut x = 0\n{}    print(x)\n}}\n",
        "    x += 1\n".repeat(25_000)
    );
    compiled(&Context::create(), &src);
}

/// No float instruction carries a fast-math flag, so `-O2` keeps every result exact to IEEE
/// 754. The operands come from the arguments' count, so `-O2` cannot fold the operations away,
/// and each comparison is printed alone: together, `s <= b || s >= b || s != b` folds to true.
/// `a` is a quotient, NaN when the count is 0: from LLVM 23, the `instcombine` pass adds `nnan`
/// or `ninf` where it proves no operand or result is NaN or infinite, as for the product of two
/// counts.
#[test]
fn float_ops_should_have_no_fast_math() {
    let context = Context::create();
    let module = optimized_at(
        &context,
        "fn ops(a: f64, b: f64) -> bool {\n    let s = -(a + b - a * b / a % b)\n    print(s < a)\n    print(s <= b)\n    print(s > a)\n    print(s >= b)\n    print(s == a)\n    s != b\n}\n\nfn main(args: [string]) {\n    let n = args.len()\n    print(ops(f64(n) / f64(n), f64(n + 1)))\n}",
        OptLevel::O2,
    );
    let ir = module.print_to_string().to_string();
    for wanted in ["fadd", "frem", "fcmp une"] {
        assert!(ir.contains(wanted), "missing {wanted:?} in\n{ir}");
    }
    let opcodes = ["fadd", "fsub", "fmul", "fdiv", "frem", "fneg", "fcmp"];
    let flags = [
        "fast", "nnan", "ninf", "nsz", "arcp", "contract", "afn", "reassoc",
    ];
    let mut seen = 0;
    for line in ir.lines() {
        let Some((_, text)) = line.split_once(" = ") else {
            continue;
        };
        let mut words = text.split_whitespace();
        if !words.next().is_some_and(|op| opcodes.contains(&op)) {
            continue;
        }
        seen += 1;
        // The words between the opcode and the type: `fcmp`'s predicate, or a flag.
        for word in words.take_while(|w| *w != "double") {
            assert!(!flags.contains(&word), "{line}");
        }
    }
    assert!(seen >= 7, "{ir}");
}

/// `i64(x)` from an `f64` converts with the saturating `llvm.fptosi.sat`, never a plain
/// `fptosi`, which is poison out of range: the range check and the round trip decide the flag.
#[test]
fn float_to_int_saturates() {
    let context = Context::create();
    let ir = compiled(
        &context,
        "fn f(x: f64) -> i64? { i64(x) }\n\nfn main() {\n    print(f(2.0) ?? 0)\n}",
    )
    .print_to_string()
    .to_string();
    let body = function_body(&ir, "define internal { i1, i64 } @sisu.f(");
    assert!(body.contains("@llvm.fptosi.sat.i64.f64"), "{body}");
    assert!(
        !body.lines().any(|l| l.contains(" fptosi ")),
        "a plain `fptosi` in\n{body}"
    );
    // The range check is ordered, so `nan` is out of range, and the round trip is `oeq`.
    for wanted in [
        "fcmp oge double",
        "fcmp olt double", // spellchecker:disable-line
        "sitofp",
        "fcmp oeq double",
    ] {
        assert!(body.contains(wanted), "missing {wanted:?} in\n{body}");
    }
}

/// The names of the `@sisu_` functions `ir` mentions.
fn runtime_symbols(ir: &str) -> std::collections::BTreeSet<&str> {
    ir.split(|c: char| !(c.is_alphanumeric() || matches!(c, '@' | '_' | '.')))
        .filter(|word| word.starts_with("@sisu_"))
        .collect()
}

/// An `f64` method is an LLVM intrinsic, except `hypot`, which is the one `libm` call, and none
/// adds a runtime function. `min`, `max` and `clamp` are `minimumnum` and `maximumnum`: `minnum`
/// and `maxnum` leave the sign of a zero result unspecified, and LLVM picks it differently at
/// `-O0` and `-O2`.
#[test]
fn methods_lower_to_intrinsics_and_libm() {
    let context = Context::create();
    let ir = compiled(
        &context,
        "fn f(x: f64, y: f64) -> f64 {\n    x.sqrt() + x.round() + x.min(y) + x.max(y) + x.clamp(y, y) + x.hypot(y) + x.abs() + x.ln() + x.pow(y) + x.atan2(y)\n}\n\nfn main() {\n    let _ = f(1.0, 2.0)\n}",
    )
    .print_to_string()
    .to_string();
    for wanted in [
        "@llvm.sqrt.f64",
        "@llvm.round.f64",
        "@llvm.minimumnum.f64",
        "@llvm.maximumnum.f64",
        "@llvm.fabs.f64",
        "@llvm.log.f64",
        "@llvm.pow.f64",
        "@llvm.atan2.f64",
        "declare double @hypot(double, double)",
    ] {
        assert!(ir.contains(wanted), "missing {wanted:?} in\n{ir}");
    }
    for unwanted in ["minnum", "maxnum"] {
        assert!(!ir.contains(unwanted), "{unwanted} in\n{ir}");
    }
    let baseline = compiled(
        &context,
        "fn f(x: f64, y: f64) -> f64 { x + y }\n\nfn main() {\n    let _ = f(1.0, 2.0)\n}",
    )
    .print_to_string()
    .to_string();
    assert_eq!(runtime_symbols(&ir), runtime_symbols(&baseline));
}

/// A module that calls no method that needs `hypot` does not declare it.
#[test]
fn hypot_is_declared_on_first_use() {
    let context = Context::create();
    let ir = compiled(&context, "fn main() {\n    let _ = 1.0.sqrt()\n}")
        .print_to_string()
        .to_string();
    assert!(!ir.contains("hypot"), "{ir}");
}

/// The classification methods are float compares, not calls: `is_nan` is `uno x, x`, and the
/// others compare `fabs x` with infinity.
#[test]
fn classification_is_float_compares() {
    let context = Context::create();
    let ir = compiled(
        &context,
        "fn nan(x: f64) -> bool { x.is_nan() }\nfn finite(x: f64) -> bool { x.is_finite() }\nfn infinite(x: f64) -> bool { x.is_infinite() }\nfn main() {\n    let _ = nan(1.0) || finite(1.0) || infinite(1.0)\n}",
    )
    .print_to_string()
    .to_string();
    let nan = function_body(&ir, "define internal i1 @sisu.nan(");
    assert!(nan.contains("fcmp uno double"), "{nan}");
    assert!(!nan.contains("call"), "{nan}");
    let finite = function_body(&ir, "define internal i1 @sisu.finite(");
    assert!(finite.contains("@llvm.fabs.f64"), "{finite}");
    assert!(finite.contains("fcmp olt double"), "{finite}"); // spellchecker:disable-line
    assert!(finite.contains("+inf"), "{finite}");
    let infinite = function_body(&ir, "define internal i1 @sisu.infinite(");
    assert!(infinite.contains("@llvm.fabs.f64"), "{infinite}");
    assert!(infinite.contains("fcmp oeq double"), "{infinite}");
    assert!(infinite.contains("+inf"), "{infinite}");
}

/// `i64` `min`, `max` and `clamp` are the prelude's methods, and at `-O2` the inliner makes each
/// an `llvm.smin.i64` or `llvm.smax.i64` call, with no call of a prelude function left.
#[test]
fn integer_min_max_clamp_should_be_smin_and_smax_at_o2() {
    let context = Context::create();
    let module = optimized_after(
        &context,
        "fn lo(a: i64, b: i64) -> i64 { a.min(b) }\nfn hi(a: i64, b: i64) -> i64 { a.max(b) }\nfn both(a: i64, b: i64, c: i64) -> i64 { a.clamp(b, c) }\nfn main(args: [string]) {\n    let a = 5 - args.len()\n    let b = args.len() - 7\n    print(lo(a, b) + hi(a, b) + both(a, b, 3 - a))\n}",
        OptLevel::O2,
        |module| keep_functions(module, "lo,hi,both"),
    );
    let ir = module.print_to_string().to_string();
    let lo = function_body(&ir, "@sisu.lo(");
    let hi = function_body(&ir, "@sisu.hi(");
    let both = function_body(&ir, "@sisu.both(");
    assert!(
        lo.contains("@llvm.smin.i64") && !lo.contains("@llvm.smax.i64"),
        "{lo}"
    );
    assert!(
        hi.contains("@llvm.smax.i64") && !hi.contains("@llvm.smin.i64"),
        "{hi}"
    );
    assert!(
        both.contains("@llvm.smin.i64") && both.contains("@llvm.smax.i64"),
        "{both}"
    );
    for body in [lo, hi, both] {
        assert!(!body.contains("@sisu.i64."), "{body}");
    }
}

/// The names of the two hidden last parameters of the function that starts with `header` in
/// `ir`, a location pointer and its length.
fn hidden_location(ir: &str, header: &str) -> (String, String) {
    let (_, rest) = ir
        .split_once(header)
        .unwrap_or_else(|| panic!("no {header} in\n{ir}"));
    let line = rest.lines().next().expect("the header should have a line");
    let (params, _) = line.rsplit_once(')').expect("the header should close");
    let parts: Vec<&str> = params.split(", ").collect();
    let [.., at_param, len_param] = parts[..] else {
        panic!("the function should end with location parameters: {params}");
    };
    assert!(
        at_param.starts_with("ptr ") && len_param.starts_with("i64 "),
        "location parameters should be (ptr, i64): {params}"
    );
    let at = at_param.rsplit(' ').next().expect("a parameter has a name");
    let at_len = len_param
        .rsplit(' ')
        .next()
        .expect("a parameter has a name");
    (at.to_string(), at_len.to_string())
}

/// A prelude function takes its caller's location as two hidden last parameters, a pointer and a
/// length. Its overflow check and its bounds check pass them to the runtime, and a call from the
/// user's `main` passes the location of the call.
#[test]
fn a_prelude_function_should_report_the_location_it_got_from_its_caller() {
    let context = Context::create();
    let module = compiled(
        &context,
        "fn main() {\n    print([1, 2].sum() + [1, 2].iter().sum())\n}",
    );
    let ir = module.print_to_string().to_string();
    let header = "define internal i64 @\"sisu.[i64].Iterable.sum\"(";
    let (at, at_len) = hidden_location(&ir, header);
    let sum = function_body(&ir, header);
    let overflow =
        format!("call void @sisu_panic_message(ptr {at}, i64 {at_len}, ptr @report.text");
    let bounds = format!("call void @sisu_panic_bounds(ptr {at}, i64 {at_len}, i64 ");
    assert!(sum.contains(&overflow), "{overflow} in\n{sum}");
    assert!(sum.contains(&bounds), "{bounds} in\n{sum}");
    let iter_sum_header = "define internal i64 @\"sisu.$ArrayIter<i64>.Iterable.sum\"(";
    let (iter_at, iter_at_len) = hidden_location(&ir, iter_sum_header);
    let iter_sum = function_body(&ir, iter_sum_header);
    let next_call = format!(", ptr {iter_at}, i64 {iter_at_len})");
    assert!(
        iter_sum.contains("@\"sisu.$ArrayIter<i64>.Iterator.next\"(")
            && iter_sum.contains(&next_call),
        "{next_call} in\n{iter_sum}"
    );
    let next_header = "define internal { i1, i64 } @\"sisu.$ArrayIter<i64>.Iterator.next\"(";
    let (next_at, next_at_len) = hidden_location(&ir, next_header);
    let next_body = function_body(&ir, next_header);
    let next_bounds =
        format!("call void @sisu_panic_bounds(ptr {next_at}, i64 {next_at_len}, i64 ");
    assert!(
        next_body.contains(&next_bounds),
        "{next_bounds} in\n{next_body}"
    );
    // The call starts at the `[` on line 2, column 11 of the source.
    let location = "test.sisu:2:11";
    let constant = format!("c\"{location}\\00\"");
    let global = ir
        .lines()
        .find(|l| l.contains(&format!("{constant},")))
        .and_then(|l| l.split(" = ").next())
        .unwrap_or_else(|| panic!("no constant {constant} in\n{ir}"));
    let main = function_body(&ir, "define internal void @sisu.main(");
    let call = format!(", ptr {global}, i64 {})", location.len());
    assert!(
        main.contains("call i64 @\"sisu.[i64].Iterable.sum\"(ptr ") && main.contains(&call),
        "{call} in\n{main}"
    );
}

/// The prelude's `panic` names the location of the user's call, like its checks do. A location
/// baked from a span of the prelude would be an internal error.
#[test]
fn panic_in_a_prelude_function_should_report_the_location_of_its_caller() {
    let context = Context::create();
    let prelude =
        "extend [i64] {\n    fn probe(self) -> i64 {\n        panic(\"boom\")\n    }\n}\n";
    let module = compiled_over(
        &context,
        prelude,
        "fn main() {\n    print([1, 2].probe())\n}",
        false,
        |_| {},
    );
    let ir = module.print_to_string().to_string();
    let header = "define internal i64 @\"sisu.[i64].probe\"(";
    let (at, at_len) = hidden_location(&ir, header);
    let panic = format!("call void @sisu_panic_message(ptr {at}, i64 {at_len}, ");
    let probe = function_body(&ir, header);
    assert!(probe.contains(&panic), "{panic} in\n{probe}");
}

/// The prelude's `dbg` names the location of the user's call. The checker reads the text of the
/// argument from the prelude's text, which a prelude span indexes.
#[test]
fn dbg_in_a_prelude_function_should_report_the_location_of_its_caller() {
    let context = Context::create();
    let prelude =
        "extend [i64] {\n    fn probe(self) -> i64 {\n        dbg(self)\n        1\n    }\n}\n";
    let module = compiled_over(
        &context,
        prelude,
        "fn main() {\n    print([1, 2].probe())\n}",
        false,
        |_| {},
    );
    let ir = module.print_to_string().to_string();
    let header = "define internal i64 @\"sisu.[i64].probe\"(";
    let (at, at_len) = hidden_location(&ir, header);
    let probe = function_body(&ir, header);
    let shows_location = |line: &&str| {
        line.contains("@sisu_show_str(") && line.contains(&format!("ptr {at}, i64 {at_len})"))
    };
    assert!(
        probe.lines().any(|line| shows_location(&line)),
        "a `sisu_show_str` of ({at}, {at_len}) in\n{probe}"
    );
}

/// An enum of the prelude that is not generic, with a written `to_string` and `eq`: the user's
/// file builds it.
const WRITTEN_PRELUDE: &str = "enum Light: Display, Eq {\n    Red\n    Green\n    fn to_string(self) -> string { \"light\" }\n    fn eq(self, other: Self) -> bool { true }\n}\n";

/// The text that a helper passes as the location of a prelude method: a helper is shared by all
/// callers of its type, so it has no caller to name.
const HELPER_LOCATION: &str = "<prelude>";

/// The user's file builds an enum of the prelude, and prints it. The helper that writes it calls
/// the written `to_string`, which takes the two location parameters of a prelude function. The
/// helper passes them, with the text `<prelude>`.
#[test]
fn a_show_helper_should_pass_a_location_to_a_written_to_string_of_the_prelude() {
    let context = Context::create();
    let module = compiled_over(
        &context,
        WRITTEN_PRELUDE,
        "fn main() {\n    print([Light.Red])\n    print(\"{Light.Green}\")\n}",
        false,
        |_| {},
    );
    let ir = module.print_to_string().to_string();
    assert!(ir.contains(&format!("c\"{HELPER_LOCATION}\\00\"")), "{ir}");
    let length = HELPER_LOCATION.len();
    let (helper, method) = (
        "define internal void @sisu_show.Light(",
        "@sisu.Light.to_string(",
    );
    let body = function_body(&ir, helper);
    let call = body
        .lines()
        .find(|line| line.contains(method))
        .unwrap_or_else(|| panic!("a call of {method} in\n{body}"));
    assert!(
        call.contains("ptr @report.text") && call.contains(&format!("i64 {length})")),
        "{call}"
    );
}

/// As the test above, for the helper that compares two arrays of values whose `eq` the prelude
/// writes.
#[test]
fn an_eq_helper_should_pass_a_location_to_a_written_eq_of_the_prelude() {
    let context = Context::create();
    let module = compiled_over(
        &context,
        WRITTEN_PRELUDE,
        "fn main() {\n    print([Light.Red] == [Light.Green])\n}",
        false,
        |_| {},
    );
    let ir = module.print_to_string().to_string();
    let length = HELPER_LOCATION.len();
    let (helper, method) = ("define internal i1 @sisu_rc.eq.Light(", "@sisu.Light.eq(");
    let body = function_body(&ir, helper);
    let call = body
        .lines()
        .find(|line| line.contains(method))
        .unwrap_or_else(|| panic!("a call of {method} in\n{body}"));
    assert!(
        call.contains("ptr @report.text") && call.contains(&format!("i64 {length})")),
        "{call}"
    );
}

/// An enum of the prelude that the user's file names in a type only, with no construction, still
/// needs its layout in the program.
#[test]
fn a_prelude_class_or_enum_named_only_by_a_type_should_compile() {
    let context = Context::create();
    let src = "fn main() {\n    let l: [Light] = []\n    print(l.len())\n}";
    compiled_over(&context, WRITTEN_PRELUDE, src, false, |_| {});
}

/// A method of the prelude for a struct of the user's file, which only an implicit call
/// reaches, is in the module. Each form of implicit call takes its own path in codegen.
#[test]
fn an_implicit_call_should_reach_a_prelude_method_of_a_struct_of_the_user() {
    let context = Context::create();
    let show = "extend C {\n    fn to_string(self) -> string { \"custom\" }\n}\n";
    let eq = "extend C: Eq {\n    fn eq(self, _other: C) -> bool { true }\n}\n";
    for (row, prelude, body, method) in [
        ("print", show, "print(C())", "@sisu.C.to_string("),
        (
            "interpolation",
            show,
            "print(\"{C()}\")",
            "@sisu.C.to_string(",
        ),
        ("dbg", show, "dbg(C())", "@sisu.C.to_string("),
        (
            "optional",
            show,
            "let c: C? = C()\n    print(c)",
            "@sisu.C.to_string(",
        ),
        ("array", show, "print([C()])", "@sisu.C.to_string("),
        ("equal", eq, "print(C() == C())", "@sisu.C.Eq.eq("),
        ("not equal", eq, "print(C() != C())", "@sisu.C.Eq.eq("),
        ("array equal", eq, "print([C()] == [C()])", "@sisu.C.Eq.eq("),
    ] {
        let src = format!("struct C {{}}\nfn main() {{\n    {body}\n}}");
        let module = compiled_over(&context, prelude, &src, false, |_| {});
        let ir = module.print_to_string().to_string();
        let calls = ir
            .lines()
            .any(|l| l.contains("call ") && l.contains(method));
        assert!(calls, "{row}: a call of {method} in\n{ir}");
    }
}

/// At `-O2` the inliner removes the call of `sum` and its location parameters.
#[test]
fn sum_should_be_inlined_at_o2() {
    let context = Context::create();
    let module = optimized_at(
        &context,
        "fn main() {\n    print([1, 2].sum())\n}",
        OptLevel::O2,
    );
    let ir = module.print_to_string().to_string();
    assert!(!ir.contains("Iterable"), "{ir}");
    assert!(!ir.contains(".sum"), "{ir}");
    assert!(!ir.contains("sisu_panic_message"), "{ir}");
    assert!(!ir.contains("sisu_alloc"), "{ir}");
}

/// A swap in a loop, as quicksort's partition does it, makes its array unique once: `-O2` keeps
/// one copy path, the hoisted `unique` before the loop, inlined, and at most the bounds checks
/// of `a[j]` and `a[i]`, but drops those of the writes. It needs the TBAA tags, so that an
/// element store keeps the length; without them `-O2` keeps three bounds checks. The loop has
/// no copy path, so the order in which `unique` releases and allocates is guarded by
/// `a_barred_partition_should_make_its_array_unique_once` instead.
#[test]
fn partition_should_make_its_array_unique_once() {
    let context = Context::create();
    let module = optimized_after(
        &context,
        "fn partition(xs: [i64], pivot: i64) -> [i64] {\n    let mut a = xs\n    let mut i = 0\n    for j in 0..a.len() {\n        if a[j] < pivot {\n            let t = a[i]\n            a[i] = a[j]\n            a[j] = t\n            i += 1\n        }\n    }\n    a\n}\n\nfn main() {\n    print(partition([3, 1, 2], 2).sum())\n}",
        OptLevel::O2,
        |module| keep_functions(module, "partition"),
    );
    let ir = module.print_to_string().to_string();
    let partition = function_body(&ir, "@sisu.partition(");
    assert_eq!(
        partition.matches("@sisu_alloc_fast(").count(),
        1,
        "{partition}"
    );
    assert_eq!(partition.matches("@sisu_alloc").count(), 1, "{partition}");
    let bounds = partition.matches("call void @sisu_panic_bounds(").count();
    assert!(bounds <= 2, "{bounds} bounds checks in\n{partition}");
}

/// A string literal at a trim point skips `trim` in mir lowering. Its block is static and never
/// copies, so a table of literals emits no `@sisu_rc.trim.string` call.
#[test]
fn a_table_of_string_literals_should_call_no_trim_at_o2() {
    let context = Context::create();
    let module = optimized_after(
        &context,
        "fn table() -> [string] {\n    [\"w0\", \"w1\", \"w2\", \"w3\"]\n}\n\nfn main() {\n    print(table().len())\n}",
        OptLevel::O2,
        |module| keep_functions(module, "table"),
    );
    let ir = module.print_to_string().to_string();
    let table = function_body(&ir, "@sisu.table(");
    assert!(!table.contains("@sisu_rc.trim.string"), "{table}");
}

/// A tail call whose result is an array is a loop at `-O2`. Both branches of the `if` join in
/// one return block, and `-O2` splits the array slot into one `phi` for each field. Codegen
/// returns the call's value in the call's own block, so that `-O2` still sees `ret %call`.
#[test]
fn tail_call_returning_an_array_should_be_a_loop_at_o2() {
    let context = Context::create();
    let module = optimized_after(
        &context,
        "fn walk(acc: [i64], n: i64) -> [i64] {\n    if n == 0 {\n        acc\n    } else {\n        walk(acc, n - 1)\n    }\n}\n\nfn main() {\n    let k = (read_line() ?? \"\").len()\n    print(walk([1; k + 2], 100_000).len())\n}",
        OptLevel::O2,
        |module| keep_functions(module, "walk"),
    );
    let ir = module.print_to_string().to_string();
    let walk = function_body(&ir, "@sisu.walk(");
    assert!(
        !walk.contains("@sisu.walk("),
        "walk should loop, not call itself:\n{walk}"
    );
}

#[test]
fn match_tail_recursion_with_unused_sibling_should_eliminate_self_call_at_o2() {
    // GIVEN an owned recursive enum walk that moves `s` out of `Leaf(s)` and ignores siblings.
    let src = "\
enum Tree {
    Leaf(string)
    Node(Tree, string, Tree)
}
fn walk(t: Tree) -> string {
    match t {
        Leaf(s) => s
        Node(l, s, r) => walk(l)
    }
}
fn main() {
    let seed = read_line() ?? \"ok\"
    let t = Tree.Node(Tree.Leaf(seed), \"mid\", Tree.Leaf(\"sib\"))
    print(walk(t))
}
";
    let context = Context::create();

    // WHEN the module is optimized at `-O2`.
    let module = optimized_after(&context, src, OptLevel::O2, |module| {
        keep_functions(module, "walk");
    });
    let ir = module.print_to_string().to_string();
    let walk = function_body(&ir, "@sisu.walk(");

    // THEN the IR of `walk` contains no recursive call to `@sisu.walk(`.
    assert!(
        !walk.contains("@sisu.walk("),
        "walk should loop, not call itself:\n{walk}"
    );
}

#[test]
fn unit_tail_recursion_with_dead_local_should_eliminate_self_call_at_o2() {
    // GIVEN a `unit` recursive function with a copyable local dead on the tail-call branch.
    let src = "\
fn walk(n: i64, acc: i64, s: string) {
    if n <= 0 {
        print(acc)
    } else {
        let dead = \"{s}{n}\"
        if acc >= 0 {
            walk(n - 1, acc + 1, s)
        } else {
            print(dead)
        }
    }
}
fn main() {
    let s = read_line() ?? \"x\"
    walk(s.len() + 100, 0, s)
}
";
    let context = Context::create();

    // WHEN the module is optimized at `-O2`.
    let module = optimized_after(&context, src, OptLevel::O2, |module| {
        keep_functions(module, "walk");
    });
    let ir = module.print_to_string().to_string();
    let walk = function_body(&ir, "@sisu.walk(");

    // THEN the IR of `walk` contains no recursive call to `@sisu.walk(`.
    assert!(
        !walk.contains("@sisu.walk("),
        "walk should loop, not call itself:\n{walk}"
    );
}

/// A function of `locals` move-only structs and `locals + 1` arms. Arm `j` passes value `j` to
/// `g`, so the other locals stay live after the call. The last arm makes a text. All arms join in
/// one return block that holds one `release?` for each move-only local.
fn shared_cleanup(locals: usize) -> String {
    let lets = (1..=locals)
        .map(|i| format!("    let s{i} = Owned(text: \"x\" + k.to_string())\n"))
        .collect::<Vec<_>>()
        .concat();
    let arms = (1..=locals)
        .map(|j| format!("        {j} => g({j}, move s{j})\n"))
        .collect::<Vec<_>>()
        .concat();
    format!(
        "struct Owned: NoCopy {{\n    text: string\n}}\nfn g(k: i64, move s: Owned) -> string {{\n    s.text + k.to_string()\n}}\n\nfn f(k: i64) -> string {{\n{lets}    match k {{\n{arms}        _ => \"\"\n    }}\n}}\n\nfn main() {{\n    print(f((read_line() ?? \"\").len()).len())\n}}\n"
    )
}

/// The `ret` instructions in the function `f` of the module that `shared_cleanup(locals)` makes.
fn returns_of_shared_cleanup(locals: usize) -> usize {
    let context = Context::create();
    let ir = compiled(&context, &shared_cleanup(locals))
        .print_to_string()
        .to_string();
    function_body(&ir, "@sisu.f(")
        .lines()
        .filter(|line| line.trim_start().starts_with("ret "))
        .count()
}

/// A return block with as many cleanup statements as the limit allows is copied into the block
/// of each call that reaches it: each of the arms with a call has its own `ret`, and the
/// last arm uses the shared one.
#[test]
fn return_block_within_the_copy_limit_should_be_copied_into_each_call_block() {
    assert_eq!(
        returns_of_shared_cleanup(TAIL_COPY_LIMIT),
        TAIL_COPY_LIMIT + 1
    );
}

/// A return block with one cleanup statement more than the limit is not copied, so the work stays
/// linear. The function has one `ret`.
#[test]
fn return_block_over_the_copy_limit_should_not_be_copied() {
    assert_eq!(returns_of_shared_cleanup(TAIL_COPY_LIMIT + 1), 1);
}

/// A function of `arms` calls in nested `else` blocks, with `TAIL_COPY_LIMIT` strings. Each
/// outer `else` block runs `let _u = 0` before its inner `if`, so lowering keeps an empty `goto`
/// chain; the innermost `else` holds only `""`. Branch `j` passes `s{j % TAIL_COPY_LIMIT}` to `g`
/// and returns the result, so the other strings stay live after the call. The branches join
/// through empty `goto` blocks into one return block that releases each string.
fn elif_arms(arms: usize) -> String {
    let lets = (0..TAIL_COPY_LIMIT)
        .map(|i| format!("    let s{i} = \"x\" + k.to_string()\n"))
        .collect::<Vec<_>>()
        .concat();
    let mut chain = String::from("    \"\"\n");
    for j in (1..=arms).rev() {
        let branch = format!(
            "if k == {j} {{\n    g({j}, s{})\n}} else {{\n{chain}}}",
            j % TAIL_COPY_LIMIT
        );
        chain = if j > 1 {
            format!("let _u = 0\n{branch}\n")
        } else {
            branch
        };
    }
    format!(
        "fn g(k: i64, s: string) -> string {{\n    s + k.to_string()\n}}\n\nfn f(k: i64) -> string {{\n{lets}    {chain}\n}}\n\nfn main() {{\n    print(f((read_line() ?? \"\").len()).len())\n}}\n"
    )
}

/// The steps of `tail_return` for `src`: the blocks it walks and the statements it reads.
fn tail_steps(src: &str) -> usize {
    TAIL_STEPS.set(0);
    let context = Context::create();
    compiled(&context, src);
    TAIL_STEPS.get()
}

/// `n` calls reach one return block of `n` cleanup statements, which is over the limit. Each call
/// must stop at the size of the block, and not read its statements: reading them makes the walk
/// `n` times `n`.
#[test]
fn tail_return_should_not_read_the_statements_of_a_block_over_the_limit() {
    let steps = |n: usize| tail_steps(&shared_cleanup(n));
    assert_near_linear(steps(100), steps(200), steps(300));
}

/// `n` branches in nested `else` blocks each call and return the result. Each branch copies a
/// return block of `TAIL_COPY_LIMIT` statements and joins through `n` empty `goto` blocks. A walk
/// that follows the chain again for each block makes the steps `n` times `n`. The memo of
/// `empty_goto_ends` keeps them linear. Each branch adds two nesting levels, so sizes stay at 60
/// (127 branches reach the parser nesting limit of 256, E0071).
#[test]
fn empty_goto_chain_should_be_walked_in_linear_steps_when_each_arm_calls() {
    let src20 = elif_arms(20);
    let (program, diagnostics) = crate::front_end::front_end(&src20);
    let program = program.unwrap_or_else(|| panic!("{diagnostics:?}"));
    let mir = mir::build(&program);
    let f = mir
        .functions
        .iter()
        .find(|f| f.name == "f")
        .expect("`f` should exist in mir");
    let empty_gotos = f
        .blocks
        .iter()
        .filter(|b| b.stmts.is_empty() && matches!(b.term, Terminator::Goto(_)))
        .count();
    assert!(
        empty_gotos >= 19,
        "expected at least 19 empty goto blocks in `f`, got {empty_gotos}"
    );
    let steps = |n: usize| tail_steps(&elif_arms(n));
    assert_near_linear(steps(20), steps(40), steps(60));
}

/// A call into a `let` before an endless loop: the block of the call goes to a block that goes
/// to itself and never reaches a `return`. The walk from the call must stop.
#[test]
fn call_before_an_endless_loop_should_compile() {
    let context = Context::create();
    let module = compiled(
        &context,
        "fn g(n: i64) -> [i64] {\n    [n]\n}\n\nfn f(n: i64) -> [i64] {\n    let _a = g(n)\n    loop {}\n}\n\nfn main() {\n    if (read_line() ?? \"\").len() > 5 {\n        print(f(1).len())\n    }\n    print(1)\n}",
    );
    assert!(module.get_function("sisu.f").is_some());
}

/// `ys[i % ys.len()]` with a non-negative `i` is in range only because a length is never
/// negative: the `!range` on the length load lets `-O2` drop its bounds check.
#[test]
fn an_index_modulo_the_length_should_have_no_bounds_check_at_o2() {
    let context = Context::create();
    let module = optimized_after(
        &context,
        "fn wrap(ys: [i64], n: i64) -> i64 {\n    let mut s = 0\n    for i in 0..n {\n        s += ys[i % ys.len()]\n    }\n    s\n}\n\nfn main(args: [string]) {\n    print(wrap([1, 2, 3], args.len()))\n}",
        OptLevel::O2,
        |module| keep_functions(module, "wrap"),
    );
    let ir = module.print_to_string().to_string();
    let wrap = function_body(&ir, "@sisu.wrap(");
    assert!(wrap.contains("rem i64"), "{wrap}");
    assert!(!wrap.contains("@sisu_panic_bounds("), "{wrap}");
}

/// `an_index_modulo_the_length_should_have_no_bounds_check_at_o2` with the array from a callee
/// that `-O2` does not inline: the facts about a returned length are the caller's. The callee
/// returns the three words, and a `range` attribute holds for a parameter and not for a returned
/// struct, so the caller asserts that the length is not negative with `llvm.assume`. The callee's
/// length is one that `ipsccp` cannot prove not negative, so the assumption stays. A length that
/// it can prove, as a checked `[n; n]` or a runtime row with a `range` gives, makes it fold the
/// assumption to `true`, and then the caller has lost the fact: a known gap, with no test.
///
/// ```text
/// GIVEN an array that a function returns, which is not inlined
/// WHEN a loop indexes it with `i % ys.len()` for a non-negative `i`
/// THEN the loop has no bounds check
/// ```
#[test]
fn an_index_modulo_the_length_of_a_returned_array_should_have_no_bounds_check_at_o2() {
    let context = Context::create();
    let module = optimized_after(
        &context,
        "fn make(n: i64) -> [u8] {\n    \"abc{n}\".bytes()\n}\n\nfn wrap(n: i64, m: i64) -> i64 {\n    let ys = make(n)\n    let mut t = 0\n    for i in 0..m {\n        t += i64(ys[i % ys.len()])\n    }\n    t\n}\n\nfn main(args: [string]) {\n    print(wrap(args.len() + 1, args.len() * 7))\n}",
        OptLevel::O2,
        |module| keep_functions(module, "make,wrap"),
    );
    let ir = module.print_to_string().to_string();
    let wrap = function_body(&ir, "@sisu.wrap(");
    assert!(wrap.contains("rem i64"), "{wrap}");
    assert!(
        wrap.contains("@sisu.make("),
        "the array should come from a call: {wrap}"
    );
    assert!(!wrap.contains("@sisu_panic_bounds("), "{wrap}");
}

/// `an_index_modulo_the_length_of_a_returned_array_should_have_no_bounds_check_at_o2` with a
/// callee that returns a slice on one path. The length of `ys[1..]` is a difference that the
/// callee computes, and with the other path's length, which `ipsccp` cannot prove, the union is
/// not provable: the caller's `llvm.assume` stays, and keeps the fact. A callee that returns only
/// slices, such as `ys[1..]` alone, has a length that `ipsccp` proves not negative from the
/// ranges of its parts, so it folds the assumption to `true` and the caller loses the fact: the
/// known gap of the test above, with no test.
///
/// ```text
/// GIVEN a function that returns a slice `ys[1..]` or the array `ys`, and is not inlined
/// WHEN a loop indexes its result with `i % ys.len()` for a non-negative `i`
/// THEN the loop has no bounds check
/// ```
#[test]
fn an_index_modulo_the_length_of_a_returned_slice_should_have_no_bounds_check_at_o2() {
    let context = Context::create();
    let module = optimized_after(
        &context,
        "fn make(n: i64) -> [u8] {\n    let ys = \"abc{n}\".bytes()\n    if n > 3 { ys[1..] } else { ys }\n}\n\nfn wrap(n: i64, m: i64) -> i64 {\n    let ys = make(n)\n    let mut t = 0\n    for i in 0..m {\n        t += i64(ys[i % ys.len()])\n    }\n    t\n}\n\nfn main(args: [string]) {\n    print(wrap(args.len() + 1, args.len() * 7))\n}",
        OptLevel::O2,
        |module| keep_functions(module, "make,wrap"),
    );
    let ir = module.print_to_string().to_string();
    let wrap = function_body(&ir, "@sisu.wrap(");
    assert!(wrap.contains("rem i64"), "{wrap}");
    assert!(
        wrap.contains("@sisu.make("),
        "the slice should come from a call: {wrap}"
    );
    assert!(!wrap.contains("@sisu_panic_bounds("), "{wrap}");
}

/// The same holds with no call: a length that a function builds itself, with a checked count or
/// from a runtime call, is a value and not a load too.
///
/// ```text
/// GIVEN an array that a function builds, with `[v; n]` or from a string
/// WHEN a loop in that function indexes it with `i % ys.len()` for a non-negative `i`
/// THEN the loop has no bounds check
/// ```
#[test]
fn an_index_modulo_the_length_of_a_built_array_should_have_no_bounds_check_at_o2() {
    let context = Context::create();
    for (name, build, read) in [
        ("fill", "let ys = [n; n]", "ys[i % ys.len()]"),
        ("fill with a sum", "let ys = [n; n + 1]", "ys[i % ys.len()]"),
        (
            "chars",
            "let ys = \"abc{n}\".chars()",
            "i64(ys[i % ys.len()])",
        ),
    ] {
        let src = format!(
            "fn wrap(n: i64, m: i64) -> i64 {{\n    {build}\n    let mut t = 0\n    for i in 0..m {{\n        t += {read}\n    }}\n    t\n}}\n\nfn main(args: [string]) {{\n    print(wrap(args.len() + 1, args.len() * 7))\n}}"
        );
        let module = optimized_after(&context, &src, OptLevel::O2, |module| {
            keep_functions(module, "wrap");
        });
        let ir = module.print_to_string().to_string();
        let wrap = function_body(&ir, "@sisu.wrap(");
        assert!(wrap.contains("rem i64"), "{name}: {wrap}");
        assert!(!wrap.contains("@sisu_panic_bounds("), "{name}: {wrap}");
    }
}

/// A loop from `0` to `n` over `[v; n]` needs no bounds check at `-O2`.
///
/// ```text
/// GIVEN a function that fills an array to `n` and loops `for i in 0..n`
/// WHEN it is compiled at `-O2`
/// THEN `@sisu.sum` contains no `@sisu_panic_bounds(` call
/// ```
#[test]
fn filled_array_loop_to_its_count_should_have_no_bounds_check_at_o2() {
    let context = Context::create();
    let mut failures = Vec::new();
    for (name, src) in [
        (
            "dynamic",
            "\
fn sum(n: i64) -> i64 {
    let xs = [7; n]
    let mut t = 0
    for i in 0..n {
        t += xs[i]
    }
    t
}
fn main(args: [string]) {
    print(sum(args.len() + 2))
}
",
        ),
        (
            "let-bound constant",
            "\
fn sum() -> i64 {
    let n = 100
    let xs = [0; n]
    let mut t = 0
    for i in 0..n {
        t += xs[i]
    }
    t
}
fn main() {
    print(sum())
}
",
        ),
        (
            "counted",
            "\
fn sum(n: i64) -> i64 {
    let xs = [\"a\"; n]
    let mut t = 0
    for i in 0..n {
        t += xs[i].len()
    }
    t
}
fn main(args: [string]) {
    print(sum(args.len() + 2))
}
",
        ),
    ] {
        let module = optimized_after(&context, src, OptLevel::O2, |module| {
            keep_functions(module, "sum");
        });
        let ir = module.print_to_string().to_string();
        let sum = function_body(&ir, "@sisu.sum(");
        if sum.contains("@sisu_panic_bounds(") {
            failures.push(format!(
                "{name}: @sisu.sum should have no bounds check at -O2:\n{sum}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

/// An array is three scalar parameters, and its length has the per-element range of a length. Once
/// the slots are values, the body of `len` is the length parameter itself: it loads nothing.
///
/// ```text
/// GIVEN a function that takes an `[i64]` array or a zero-sized `[Empty]` array
/// WHEN it is compiled and its slots become values
/// THEN `[i64]` gets `range(i64 0, 1152921504606846973)`, `[Empty]` keeps 2^63, and `f` has no load
/// ```
#[test]
fn array_parameter_should_be_three_scalars_with_a_ranged_length() {
    let context = Context::create();
    let module = optimized_at(
        &context,
        "struct Empty {}\n\
fn f(xs: [i64]) -> i64 {\n    xs.len()\n}\n\
fn g(xs: [Empty]) -> i64 {\n    xs.len()\n}\n\
fn main() {\n    print(f([1]))\n    print(g([Empty()]))\n}",
        OptLevel::O0,
    );
    // `mem2reg` only, so that `f` and `g` stay functions and their slots become values.
    let ir = module.print_to_string().to_string();
    let header_f = ir
        .lines()
        .find(|line| line.contains("@sisu.f("))
        .unwrap_or_else(|| panic!("no `f` in\n{ir}"));
    // `i64` elements have size 8, align 8, header offset 24: `largest() + 1 = 1152921504606846973`.
    assert!(
        header_f.contains("(ptr ") && header_f.contains(", ptr "),
        "{header_f}"
    );
    assert!(
        header_f.contains("i64 noundef range(i64 0, 1152921504606846973)"),
        "{header_f}"
    );
    let body_f = function_body(&ir, "@sisu.f(");
    assert!(!body_f.contains("load "), "{body_f}");

    let header_g = ir
        .lines()
        .find(|line| line.contains("@sisu.g("))
        .unwrap_or_else(|| panic!("no `g` in\n{ir}"));
    // Zero-sized elements keep `[0, 2^63)`, printed by LLVM as `-9223372036854775808`.
    assert!(
        header_g.contains("i64 noundef range(i64 0, -9223372036854775808)"),
        "{header_g}"
    );
}

/// An optional array keeps its `None` in a null block: it is the same three words, and `None` is
/// all zeros.
///
/// ```text
/// GIVEN an optional array
/// WHEN it is compared with None, and None is returned
/// THEN the type is { ptr, ptr, i64 }, the test reads the first word, and None is zero
/// ```
#[test]
fn optional_array_should_use_a_null_block_as_none() {
    let context = Context::create();
    let ir = compiled(
        &context,
        "fn present(xs: [i64]?) -> bool {\n    xs != None\n}\n\nfn none() -> [i64]? {\n    None\n}\n\nfn main() {\n    print(present(none()))\n}",
    )
    .print_to_string()
    .to_string();
    let none = function_body(&ir, "@sisu.none(");
    assert!(
        none.contains("store { ptr, ptr, i64 } zeroinitializer"),
        "{none}"
    );
    let present = function_body(&ir, "@sisu.present(");
    assert!(
        present.contains("extractvalue { ptr, ptr, i64 }"),
        "{present}"
    );
    assert!(
        present.contains("icmp ne ptr ") && present.contains(", null"),
        "{present}"
    );
}

/// `partition_should_make_its_array_unique_once` with a `return a` in the loop, which bars the
/// hoist: the writes in the loop call `unique` again. So the copy path that the TBAA tags and
/// `unique`'s early release fold away is still there to guard. Same assertions.
#[test]
fn a_barred_partition_should_make_its_array_unique_once() {
    let context = Context::create();
    let module = optimized_after(
        &context,
        "fn partition(xs: [i64], pivot: i64, stop: i64) -> [i64] {\n    let mut a = xs\n    let mut i = 0\n    for j in 0..a.len() {\n        if j == stop {\n            return a\n        }\n        if a[j] < pivot {\n            let t = a[i]\n            a[i] = a[j]\n            a[j] = t\n            i += 1\n        }\n    }\n    a\n}\n\nfn main(args: [string]) {\n    print(partition([3; args.len() + 1], 2, 5).sum())\n}",
        OptLevel::O2,
        |module| keep_functions(module, "partition"),
    );
    let ir = module.print_to_string().to_string();
    let partition = function_body(&ir, "@sisu.partition(");
    assert_eq!(
        partition.matches("@sisu_alloc_fast(").count(),
        1,
        "{partition}"
    );
    assert_eq!(partition.matches("@sisu_alloc").count(), 1, "{partition}");
    let bounds = partition.matches("call void @sisu_panic_bounds(").count();
    assert!(bounds <= 2, "{bounds} bounds checks in\n{partition}");
}

/// `[true; n]` and `[b; n]` fill with one `memset` at `-O2`: the non-zero fill path stores a byte,
/// which LLVM's loop-idiom pass turns into a `memset`, and an `i1` store it does not.
#[test]
fn a_bool_fill_should_be_a_memset_at_o2() {
    let context = Context::create();
    let module = optimized_after(
        &context,
        "fn f(n: i64) -> [bool] {\n    [true; n]\n}\n\nfn g(b: bool, n: i64) -> [bool] {\n    [b; n]\n}\n\nfn main(args: [string]) {\n    let n = args.len()\n    print(f(n).len() + g(n > 1, n).len())\n}",
        OptLevel::O2,
        |module| keep_functions(module, "f,g"),
    );
    let ir = module.print_to_string().to_string();
    let fill_header = ir
        .lines()
        .find(|line| line.starts_with("define ") && line.contains("@\"sisu_rc.fill.[bool]\"("))
        .unwrap_or_else(|| panic!("no @\"sisu_rc.fill.[bool]\" definition in\n{ir}"));
    let fill = function_body(&ir, fill_header);
    assert!(fill.contains("@llvm.memset"), "{fill}");
    for name in ["f", "g"] {
        let body = function_body(&ir, &format!("@sisu.{name}("));
        assert!(body.contains("@\"sisu_rc.fill.[bool]\"("), "{body}");
    }
}

/// `compare`'s `repeats`: pair removal borrows both elements that the inner loop compares, so
/// at `-O2` the function retains nothing. Before it, each comparison retained both. `-O2`
/// inlines `@sisu_rc.retain.string`, so the test also rejects its inlined blocks
/// (`sisu_rc.retain.string.exit`).
#[test]
fn element_comparison_in_a_loop_should_retain_nothing() {
    let context = Context::create();
    let module = optimized_after(
        &context,
        "fn repeats(xs: [string]) -> i64 {\n    let mut n = 0\n    for i in 0..xs.len() {\n        for j in 0..i {\n            if xs[i] == xs[j] { n += 1 }\n        }\n    }\n    n\n}\n\nfn main() {\n    print(repeats([\"a\", \"b\", \"a\"]))\n}",
        OptLevel::O2,
        |module| keep_functions(module, "repeats"),
    );
    let ir = module.print_to_string().to_string();
    let repeats = function_body(&ir, "@sisu.repeats(");
    assert!(!repeats.contains("sisu_rc.retain"), "{repeats}");
}

/// `look` passes its borrowed array to `size`, which borrows it too: at `-O2` neither function
/// counts it. Before inference, `look` moved `xs` into `size`, which released it.
#[test]
fn size_of_a_borrowed_array_should_count_nothing() {
    let context = Context::create();
    let module = optimized_after(
        &context,
        "fn size(xs: [i64]) -> i64 {\n    xs.len() + 1\n}\nfn look(xs: [i64]) -> i64 { size(xs) }\n\
         fn main(args: [string]) {\n    print(look([0; args.len()]) + look([1, 2]))\n}",
        OptLevel::O2,
        |module| keep_functions(module, "look,size"),
    );
    let ir = module.print_to_string().to_string();
    for name in ["look", "size"] {
        let body = function_body(&ir, &format!("@sisu.{name}("));
        assert!(!body.contains("sisu_rc."), "{body}");
    }
}

/// A loop makes the arrays it writes unique before it starts. `f`'s raw IR, split at each
/// `loop.body` label: the count of `unique` calls before the first loop body, then in each
/// piece from a loop body on. The blocks are in mir's order, where a loop's exit block may sit
/// in another loop's piece, so no `f` writes after a loop.
#[test]
fn a_loop_should_make_its_written_arrays_unique_before_it_starts() {
    use crate::mir::tests::hoist::{
        APPEND, B6, BOTH_WRITE, GRID, OUTER_BARRED_INNER_HOISTS, PARTITION,
    };
    let cases: [(&str, &str, &[usize]); 6] = [
        ("partition", PARTITION, &[1, 0]),
        ("grid", GRID, &[1, 1]),
        ("nested_both_write", BOTH_WRITE, &[1, 0, 0]),
        ("outer_barred", OUTER_BARRED_INNER_HOISTS, &[0, 1, 0]),
        ("append", APPEND, &[1, 0]),
        ("b6", B6, &[1, 0]),
    ];
    let mut found = Vec::new();
    let mut irs = Vec::new();
    for (name, src, _) in cases {
        let context = Context::create();
        let module = compiled(&context, &format!("{src}\nfn main() {{}}"));
        let ir = module.print_to_string().to_string();
        let f = function_body(&ir, "@sisu.f(");
        let mut pieces = vec![0];
        for line in f.lines() {
            if line.starts_with("loop.body") {
                pieces.push(0);
            }
            *pieces.last_mut().unwrap() += line.matches("call void @\"sisu_rc.unique.").count();
        }
        irs.push(format!("{name}:\n{f}"));
        found.push((name, pieces));
    }
    let expected: Vec<_> = cases
        .iter()
        .map(|&(name, _, counts)| (name, counts.to_vec()))
        .collect();
    let irs = irs.join("\n");
    assert_eq!(found, expected, "{irs}");
}

/// Each block is named after its mir index (`bbN`), or after its loop role: `loop.pre` for a
/// pre-header, `loop.body` for a header. Loop blocks compare by role prefix, since the digits
/// LLVM appends to repeated names are its own.
#[test]
fn blocks_are_named_after_their_index_or_loop_role() {
    let context = Context::create();
    let module = compiled(
        &context,
        "fn f() {\n    for i in 0..2 {\n        for j in 0..3 {\n            print(j)\n        }\n    }\n\
             for k in 0..4 {\n        print(k)\n    }\n}\nfn main() {}",
    );
    let f = module
        .get_function("sisu.f")
        .expect("`f` should be defined");
    let names: Vec<String> = f
        .get_basic_block_iter()
        .map(|b| b.get_name().to_string_lossy().into_owned())
        .map(|n| {
            if n.starts_with("loop.") {
                n.trim_end_matches(|c: char| c.is_ascii_digit()).to_owned()
            } else {
                n
            }
        })
        .collect();
    let expected = [
        "loop.pre",
        "loop.body",
        "loop.pre",
        "bb3",
        "loop.body",
        "bb5",
        "bb6",
        "bb7",
        "bb8",
        "bb9",
        "loop.pre",
        "loop.body",
        "bb12",
        "bb13",
        "bb14",
        "bb15",
    ];
    assert_eq!(names, expected, "{}", f.print_to_string());
}

/// Whether `==` on an enum is reflexive is worked out once for the program: a walk from each
/// `eq` helper's type reads a chain of enums quadratically.
#[test]
fn reflexivity_should_read_linearly() {
    let reads = |n: usize| {
        let enums = (0..n)
            .map(|i| format!("enum C{i} {{\n    End\n    Next(C{})\n}}\n", i + 1))
            .collect::<Vec<_>>()
            .concat();
        let src = format!(
            "{enums}enum C{n} {{\n    End\n}}\nfn main() {{\n    print(C0.End == C0.End)\n}}\n"
        );
        TYPE_READS.set(0);
        let context = Context::create();
        compiled(&context, &src);
        TYPE_READS.get()
    };
    assert_near_linear(reads(100), reads(200), reads(300));
}

/// The `show` of an enum in a component with boxes is written by one loop over the component. The
/// loop gives each member its index in the `kind` switch. It gives each link the index of the
/// enum it enters. A search of the component for each member or link reads a ring of enums
/// quadratically. A search in the `show` helper of each enum reads it quadratically too. So each
/// enum of the ring links to the next, and `print` writes every enum of the ring.
#[test]
fn show_of_a_component_should_find_each_member_in_linear_steps() {
    let scans = |n: usize| {
        let enums = (0..n)
            .map(|i| format!("enum R{i} {{\n    End\n    Link(R{})\n}}\n", (i + 1) % n))
            .collect::<Vec<_>>()
            .concat();
        let prints = (0..n)
            .map(|i| format!("    print(R{i}.End)\n"))
            .collect::<Vec<_>>()
            .concat();
        let src = format!("{enums}fn main() {{\n{prints}}}\n");
        MEMBER_SCANS.set(0);
        let context = Context::create();
        compiled(&context, &src);
        MEMBER_SCANS.get()
    };
    assert_near_linear(scans(100), scans(200), scans(300));
}

/// Codegen computes the layout of an `n`-layer optional once per layer. `niche` and the
/// `Optional` arm of `llvm_type` cache each type. Without those caches, walks over the layers
/// grow quadratically or cubically (#461).
#[test]
fn deep_optionals_should_take_linear_layout_steps() {
    let steps = |program: &dyn Fn(usize) -> String, n: usize| {
        LAYOUT_STEPS.set(0);
        let context = Context::create();
        compiled(&context, &program(n));
        LAYOUT_STEPS.get()
    };
    // A field and a parameter of an array optional, which has a niche for one layer only.
    let held = |n: usize| {
        let q = "?".repeat(n);
        format!(
            "struct Holder {{\n    xs: [i64]{q}\n}}\n\nfn store(mut h: Holder, xs: [i64]{q}) {{\n    h.xs = xs\n}}\n\nfn main() {{\n    let mut h = Holder(xs: None)\n    store(mut h, None)\n    print(h.xs == None)\n}}\n"
        )
    };
    // A `bool` has a niche for each layer until the `i8` has no spare value.
    let niche_chain = |n: usize| {
        let q = "?".repeat(n);
        format!("fn main() {{\n    let x: bool{q} = None\n    print(x == None)\n}}\n")
    };
    assert_near_linear_for(
        "held: ",
        steps(&held, 40),
        steps(&held, 80),
        steps(&held, 120),
    );
    assert_near_linear_for(
        "bool: ",
        steps(&niche_chain, 40),
        steps(&niche_chain, 80),
        steps(&niche_chain, 120),
    );
}

/// The ring of `n` enums of #245. Each enum links to the next. `main` compares every `End` with
/// itself, so each enum gets its `walk`, `release` and `eq` helpers.
fn enum_ring(n: usize) -> String {
    let enums = (0..n)
        .map(|i| format!("enum R{i} {{\n    End\n    Link(R{})\n}}\n", (i + 1) % n))
        .collect::<Vec<_>>()
        .concat();
    let compares = (0..n)
        .map(|i| format!("    print(R{i}.End == R{i}.End)\n"))
        .collect::<Vec<_>>()
        .concat();
    format!("{enums}fn main() {{\n{compares}}}\n")
}

/// `==` on an enum of a component with boxes finds the index of each member and of each link
/// in the component. The `walk` helper of each member finds the index of each boxed field the
/// same way. Each of these is one lookup in the table of the component. A search of the
/// component for any of them reads a ring of enums quadratically.
///
/// The count is exact, so a call site that stops using the lookup helper makes the count fall
/// and fails the test.
#[test]
fn eq_and_walk_of_a_component_should_find_each_member_in_linear_steps() {
    let scans = |n: usize| {
        MEMBER_SCANS.set(0);
        let context = Context::create();
        compiled(&context, &enum_ring(n));
        MEMBER_SCANS.get()
    };
    // Each enum counts 4. The table counts 1. The `walk` of the enum counts 1 lookup for its
    // boxed field. Its `eq` counts 1 lookup for the enum itself and 1 for the link.
    assert_eq!(scans(100), 4 * 100);
    assert_eq!(scans(200), 4 * 200);
}

/// The `walk`, `release` and `drain` helper of each member of a component with boxes uses the
/// type of the heads of the component. A struct type with one element for each member, built
/// and printed at each use, makes the module quadratic in the size of the ring. The heads type
/// is an array, so each use prints it in constant size.
#[test]
fn drop_of_an_enum_component_should_print_the_heads_type_in_linear_size() {
    let size = |n: usize| {
        let context = Context::create();
        compiled(&context, &enum_ring(n))
            .print_to_string()
            .to_bytes()
            .len()
    };
    assert_near_linear(size(100), size(200), size(300));
}

/// The slot for the heads of a component is zeroed by one `memset` of constant size. A store of
/// a zero array would be one store for each member, so the code of `release` would grow with
/// the ring.
#[test]
fn release_of_an_enum_ring_should_zero_the_heads_with_one_memset() {
    let context = Context::create();
    let ir = compiled(&context, &enum_ring(10))
        .print_to_string()
        .to_string();
    let release = function_body(&ir, "define internal void @sisu_rc.release.R0(ptr");
    assert_eq!(
        release.matches("call void @llvm.memset.").count(),
        1,
        "{release}"
    );
    assert!(!release.contains("store ["), "{release}");
}

/// A `take_apart` finds each place's token and kept value once: a scan of every token, or of
/// every rest, per binding would visit quadratically many places.
#[test]
fn take_apart_probes_linearly() {
    let probes = |n: usize| {
        let fields = vec!["E"; n].join(", ");
        let parts = (0..n)
            .map(|i| format!("Pair(a{i}, _)"))
            .collect::<Vec<_>>()
            .join(", ");
        let args = (0..n)
            .map(|i| format!("a{i}"))
            .collect::<Vec<_>>()
            .join(", ");
        let src = format!(
            "enum E {{\n    Leaf\n    Pair(E, E)\n    Big({fields})\n}}\n\
             fn f(e: E) -> E {{\n    match e {{\n        Big({parts}) => E.Big({args})\n        other => other\n    }}\n}}\n\
             fn main() {{}}"
        );
        TAKE_APART_PROBES.set(0);
        let context = Context::create();
        compiled(&context, &src);
        TAKE_APART_PROBES.get()
    };
    assert_near_linear(probes(100), probes(200), probes(300));
}

/// `swap` takes its scrutinee apart: an unbox of each box, which retains nothing when the box
/// has count 1, where the copying commit retained each binding.
#[test]
fn take_apart_of_swap_retains_nothing() {
    let context = Context::create();
    let ir = compiled(
        &context,
        "enum Expr {\n    Num(i64)\n    Add(Expr, Expr)\n}\n\
         fn swap(e: Expr) -> Expr {\n    match e {\n        Add(l, r) => Expr.Add(r, l)\n        other => other\n    }\n}\n\
         fn main() {}",
    )
    .print_to_string()
    .to_string();
    let header = ir
        .lines()
        .find(|line| line.starts_with("define") && line.contains("@sisu.swap("))
        .unwrap_or_else(|| panic!("no swap in\n{ir}"));
    let swap = function_body(&ir, header);
    assert_eq!(
        swap.matches("call ptr @sisu_rc.unbox.Expr(").count(),
        2,
        "{swap}"
    );
    assert!(!swap.contains("@sisu_rc.retain.Expr("), "{swap}");
}

/// An instantiation's symbol names its type arguments, which LLVM quotes, and each
/// instantiation is defined once however many calls reach it.
#[test]
fn instantiation_symbols_should_name_their_arguments() {
    let context = Context::create();
    let ir = compiled(
        &context,
        "fn first<T>(xs: [T]) -> T? {\n    if xs.len() > 0 { xs[0] } else { None }\n}\n\
         struct Stack<T> {\n    items: [T]\n    fn push(mut self, x: T) { self.items = [x] }\n}\n\
         enum E<T> {\n    A(T)\n    fn map<U>(self, u: U) -> [U] { [u] }\n}\n\
         fn main() {\n    print(first([1]) ?? 0)\n    print(first([2]) ?? 0)\n    let mut s = Stack(items: [\"a\"])\n    s.push(\"b\")\n\
             print(E.A(1).map(\"a\").len())\n}",
    )
    .print_to_string()
    .to_string();
    for symbol in [
        "@\"sisu.first<i64>\"(",
        "@\"sisu.Stack<string>.push\"(",
        "@\"sisu.E<i64>.map<string>\"(",
    ] {
        let defined = ir
            .lines()
            .filter(|line| line.starts_with("define") && line.contains(symbol))
            .count();
        assert_eq!(defined, 1, "{symbol} in\n{ir}");
    }
}

/// The program of the chain `G0<T>` ... `G{n-1}<T>`: `main` builds one `Gk<i64>` for each k and
/// compares it with itself, `G0` first.
fn chain_program(n: usize) -> String {
    chain_program_using(n, |k| format!("print(g{k} == g{k})"))
}

/// The program of the chain `G0<T>` ... `G{n-1}<T>` whose `main` runs `statement(k)` for each
/// `Gk<i64>` that it builds.
fn chain_program_using(n: usize, statement: impl Fn(usize) -> String) -> String {
    let mut src = String::new();
    for k in 0..n - 1 {
        writeln!(src, "enum G{k}<T> {{\n    A(G{}<T>)\n    End\n}}", k + 1)
            .expect("writing to a `String` should succeed");
    }
    writeln!(src, "enum G{}<T> {{\n    End(T)\n}}\nfn main() {{", n - 1)
        .expect("writing to a `String` should succeed");
    for k in 0..n - 1 {
        writeln!(src, "    let g{k}: G{k}<i64> = G{k}.End")
            .expect("writing to a `String` should succeed");
    }
    writeln!(src, "    let g{} = G{}.End(1)", n - 1, n - 1)
        .expect("writing to a `String` should succeed");
    for k in 0..n {
        writeln!(src, "    {}", statement(k)).expect("writing to a `String` should succeed");
    }
    src + "}\n"
}

/// What `mono` counts for `src`: the keys `holds` decided and the pairs the record walk entered;
/// and what the counts are after codegen built the program.
fn mono_counts(src: &str) -> ((usize, usize), (usize, usize)) {
    use crate::conformance::HOLDS_STEPS;
    use crate::mono::WALK_VISITS;

    HOLDS_STEPS.set(0);
    WALK_VISITS.set(0);
    let (program, diagnostics) = check_alone(&parse_ok(src), src, &[]);
    let program = program.unwrap_or_else(|| panic!("{diagnostics:?}"));
    let program = crate::mono::instantiate(program).unwrap_or_else(|found| panic!("{found:?}"));
    let after_mono = (HOLDS_STEPS.get(), WALK_VISITS.get());
    let mir = mir::build(&program);
    let context = Context::create();
    let machine = target_machine(OptLevel::O0).expect("the host is a target");
    let module = compile(
        &context,
        &program,
        &mir,
        "test.sisu",
        src,
        &machine,
        OptLevel::O0,
        false,
    );
    module.verify().expect("the module should verify");
    (after_mono, (HOLDS_STEPS.get(), WALK_VISITS.get()))
}

/// `mono` decides each class or enum type once, and its record walk enters each `(type, interface)`
/// pair once, however many operands reach it. The chain makes `mono` take its slow path, where
/// output ids differ from input ids. From `G0<i64>` the walk enters `G0<i64>` ... `G49<i64>` and
/// then `i64`: 51 pairs, and `holds` decides the 50 enum keys once. Without the visited set the
/// walk from `Gk<i64>` enters 51 - k pairs (1325 in all), and without the memo `holds(Gk<i64>)`
/// follows the generated rule through `Gk` ... `G49` (1275 misses). Codegen asks no conformance
/// query: it finds a written conformance in the output's records.
#[test]
fn mono_should_decide_each_type_once_and_codegen_should_ask_none() {
    let (after_mono, after_codegen) = mono_counts(&chain_program(50));
    assert_eq!(after_mono, (50, 51), "`mono` should decide each key once");
    assert_eq!(after_codegen, after_mono, "codegen should ask no query");
}

/// The counts of `mono` are linear in the number of types: 20, 40 and 60 enums, ten times the
/// smallest chain that a quadratic walk shows.
#[test]
fn mono_counts_should_grow_in_proportion_to_the_types() {
    let counts = |n| mono_counts(&chain_program(n)).0;
    let (a, b, c) = (counts(20), counts(40), counts(60));
    assert_near_linear(a.0, b.0, c.0);
    assert_near_linear(a.1, b.1, c.1);
}

/// The walk of an interpolation is the walk of a `print`: it enters each `(type, interface)` pair
/// once, and `holds` decides each enum key once, however many parts reach them.
#[test]
fn mono_should_walk_each_interpolated_type_once() {
    let interpolated = |n| chain_program_using(n, |k| format!("print(\"{{g{k}}}\")"));
    let (after_mono, after_codegen) = mono_counts(&interpolated(50));
    assert_eq!(
        after_mono,
        (50, 51),
        "`mono` should decide each key once and enter each pair once"
    );
    assert_eq!(after_codegen, after_mono, "codegen should ask no query");
    let counts = |n| mono_counts(&interpolated(n)).0;
    let (a, b, c) = (counts(20), counts(40), counts(60));
    assert_near_linear(a.0, b.0, c.0);
    assert_near_linear(a.1, b.1, c.1);
}

/// `largest<i64>` and a hand-written `largest_i64` emit the same function body, apart from their
/// names, at O0 and at `-O2`: a generic `>` on `i64` is a `Compare`, not a call of a `less`. Both
/// use `best` and `x` for their locals, so only the function name differs.
#[test]
fn generic_largest_should_emit_the_hand_written_body() {
    let body = |ty: &str| {
        format!(
            "(xs: [{ty}]) -> {ty}? {{\n    let mut best: {ty}? = None\n    for x in xs {{\n        if let b = best {{\n            if x > b {{\n                best = x\n            }}\n        }} else {{\n            best = x\n        }}\n    }}\n    best\n}}\n"
        )
    };
    let src = format!(
        "fn largest<T: Ord>{}\nfn largest_i64{}\nfn main() {{\n    print(largest([3, 9, 2]) ?? 0)\n    print(largest_i64([3, 9, 2]) ?? 0)\n}}",
        body("T"),
        body("i64")
    );
    for (level, optimized) in [("O0", false), ("O2", true)] {
        let context = Context::create();
        let keep = |module: &Module<'_>| keep_functions(module, "largest<i64>,largest_i64");
        let module = if optimized {
            optimized_after(&context, &src, OptLevel::O2, keep)
        } else {
            let module = compiled(&context, &src);
            keep(&module);
            module
        };
        let ir = module.print_to_string().to_string();
        // A panic names its position in the source, which differs between the two functions: the
        // message global and its length are placeholders. So is a loop's metadata number.
        let sited = |body: &str| -> String {
            (body.lines())
                .map(|line| match line.split_once("(ptr @report.text") {
                    Some((call, rest)) => {
                        let after = rest.splitn(3, ',').nth(2).unwrap_or_default();
                        format!("{call}(ptr @placeholder,{after}")
                    }
                    // A loop's metadata node is numbered by the functions before it.
                    None => match line.split_once("!llvm.loop !") {
                        Some((before, _)) => format!("{before}!llvm.loop !loop"),
                        None => line.to_string(),
                    },
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        // The text of `ir` from the header line of the function, up to its name's end.
        let header = |name: &str| {
            let line = (ir.lines())
                .find(|line| line.starts_with("define") && line.contains(name))
                .unwrap_or_else(|| panic!("no {name} in\n{ir}"));
            line[..line.find(name).expect("the line should hold the name") + name.len()].to_string()
        };
        let generic = function_body(&ir, &header("@\"sisu.largest<i64>\"("));
        let written = function_body(&ir, &header("@sisu.largest_i64("));
        let (generic, written) = (sited(generic), sited(written));
        for (a, b) in generic.lines().zip(written.lines()) {
            assert_eq!(a, b, "at {level}");
        }
        assert_eq!(
            generic.lines().count(),
            written.lines().count(),
            "at {level}"
        );
    }
}

/// The names of the `dbg`-mode show helpers that `ir` defines, such as `Node` for
/// `@sisu_show.dbg.Node`.
fn dbg_helpers(ir: &str) -> Vec<&str> {
    ir.lines()
        .filter(|line| line.starts_with("define "))
        .filter_map(|line| line.split_once("@sisu_show.dbg.").map(|(_, rest)| rest))
        .filter_map(|rest| rest.split_once('(').map(|(name, _)| name))
        .collect()
}

/// A recursive enum that holds no class is written by one helper, whether `print` or `dbg` asks.
/// So is a pair of enums that hold each other: no class is behind either of them.
#[test]
fn dbg_should_share_the_helper_of_a_recursive_enum_that_holds_no_class() {
    let context = Context::create();
    for (row, decls, value) in [
        (
            "a list",
            "enum List {\n    Nil\n    Cons(i64, List)\n}\n",
            "List.Cons(1, List.Nil)",
        ),
        (
            "a pair of enums",
            "enum C {\n    D(D)\n}\nenum D {\n    C(C)\n    End\n}\n",
            "C.D(D.End)",
        ),
    ] {
        let src = format!(
            "{decls}fn main() {{\n    let value = {value}\n    print(value)\n    dbg(value)\n}}"
        );
        let ir = compiled(&context, &src).print_to_string().to_string();
        assert!(dbg_helpers(&ir).is_empty(), "{row}: {ir}");
        assert!(!ir.contains("sisu_show_component.dbg"), "{row}: {ir}");
    }
}

/// `tir::layout_types` boxes a field on every cycle, so the checker cannot give codegen an
/// enum that holds itself inline. This test unboxes the one field of a recursive enum, so the
/// walk of `lay_out_enums` must stop on the cycle and not loop.
#[test]
#[should_panic(expected = "tir::layout_types should box a field on every cycle")]
fn lay_out_enums_should_panic_on_an_enum_that_holds_itself_inline() {
    let src = "enum L {\n    End\n    A(L)\n}\nfn main() {\n    let _ = L.A(L.End)\n}";
    let program = parse_ok(src);
    let (program, diagnostics) = check_alone(&program, src, &[]);
    let program = program.unwrap_or_else(|| panic!("{diagnostics:?}"));
    let mut program = crate::mono::instantiate(program).unwrap_or_else(|found| panic!("{found:?}"));
    let enums = program.enums.iter_mut().filter(|e| e.name == "L");
    for field in enums
        .flat_map(|e| &mut e.variants)
        .flat_map(|v| &mut v.fields)
    {
        assert!(field.boxed, "the checker should box the field of `L.A`");
        field.boxed = false;
    }
    let mir = mir::build(&program);
    let machine = target_machine(OptLevel::O0).expect("the host is a target");
    let context = Context::create();
    compile(
        &context,
        &program,
        &mir,
        "test.sisu",
        src,
        &machine,
        OptLevel::O0,
        false,
    );
}

/// A chain of interfaces that each inherit the two before them makes a table for each, and its
/// code grows with the interfaces, not with the paths between them.
#[test]
fn a_diamond_of_interfaces_should_build_one_table_for_each() {
    let mut src = String::from(
        "interface I1 {\n    fn f1(self)\n}\ninterface I2: I1 {\n    fn f2(self)\n}\n",
    );
    for k in 3..=30 {
        writeln!(
            src,
            "interface I{k}: I{}, I{} {{\n    fn f{k}(self)\n}}",
            k - 1,
            k - 2
        )
        .expect("writing to a string should not fail");
    }
    src.push_str("struct C: I30 {\n");
    for k in 1..=30 {
        writeln!(src, "    fn f{k}(self) {{}}").expect("writing to a string should not fail");
    }
    src.push_str("}\nfn main() {\n    let x: any I30 = C()\n    x.f30()\n    x.f1()\n}");
    let context = Context::create();
    let ir = compiled(&context, &src).print_to_string().to_string();
    for k in 1..=30 {
        assert!(
            ir.contains(&format!("@\"sisu.C:I{k}\" = internal constant")),
            "I{k} in\n{ir}"
        );
    }
    assert!(
        ir.contains("@\"sisu.C:Display\" = internal constant"),
        "{ir}"
    );
}

fn with_codegen_opt(src: &str, lay_out: bool, check: impl FnOnce(&Codegen<'_, '_>)) {
    let context = Context::create();
    let (program, diagnostics) = check_alone(&parse_ok(src), src, &[]);
    let program = program.unwrap_or_else(|| panic!("{diagnostics:?}"));
    let program = crate::mono::instantiate(program).unwrap_or_else(|found| panic!("{found:?}"));
    let machine = target_machine(OptLevel::O0).expect("the host is a target");
    let mir = mir::build(&program);
    let analyses = Analyses::new(&program, &mir, src);
    let unit = Unit::whole(mir.functions.len());
    let mut codegen = Codegen::new(
        &context,
        &program,
        &mir,
        &analyses,
        &unit,
        "test.sisu",
        src,
        &machine,
        OptLevel::O0,
        false,
    );
    if lay_out {
        codegen.lay_out_types();
    }
    check(&codegen);
}

/// Runs `check` on the `Codegen` of `src`, which needs no layout for the drop decisions.
fn with_codegen(src: &str, check: impl FnOnce(&Codegen<'_, '_>)) {
    with_codegen_opt(src, false, check);
}

/// GIVEN a leaf array, an array of a recursive enum, and boxes of a number and of a recursive enum
/// WHEN the program shows and compares them
/// THEN only the helpers that a chain can go through call `sisu_stack_grow`
///
/// `sisu_stack_grow` has a cost at each call, so a leaf array must not pay it.
#[test]
fn stack_growth_should_guard_only_the_helpers_of_a_chain() {
    let src = "enum Tree {
    Leaf
    Node([Tree])
}

enum Link {
    End
    Next(any Display)
}

fn main() {
    print([1, 2] == [1, 2])
    print([1])
    print(Tree.Node([]) == Tree.Leaf)
    print(Tree.Node([]))
    let number: any Display = 1
    print(number)
    let link: any Display = Link.End
    print(link)
}";
    let context = Context::create();
    let ir = compiled(&context, src).print_to_string().to_string();
    for name in [
        "\"sisu_rc.eq.[Tree]\"",
        "\"sisu_show.[Tree]\"",
        "sisu_any.show.Link",
    ] {
        let wanted = format!("@sisu_stack_grow(ptr @{}", thunk_of(name));
        assert!(definition(&ir, name).contains(&wanted), "{name} in\n{ir}");
    }
    for name in [
        "\"sisu_rc.eq.[i64]\"",
        "\"sisu_show.[i64]\"",
        "sisu_any.show.i64",
        "sisu_rc.eq.Tree",
        "sisu_show.Tree",
    ] {
        let body = definition(&ir, name);
        assert!(!body.contains("sisu_stack_grow"), "{name} in\n{ir}");
    }
}

/// The name of the thunk of the helper `name`, which LLVM prints in quotes when `name` has them.
fn thunk_of(name: &str) -> String {
    match name.strip_suffix('"') {
        Some(quoted) => format!("{quoted}.thunk\""),
        None => format!("{name}.thunk"),
    }
}

/// The drop glue of an `any` box has its own weight: the box of `[Link]` opens `release.[Link]`
/// and then `drop.[Link]` counts, but the array opens the frames of `Link`, and each `?` adds
/// none. The glue of a box whose value is bounded does not count.
#[test]
fn box_drop_weight_should_be_separate_from_the_array_it_holds() {
    let src = "enum Link {
    End
    Next(any Display)
}

fn main() {}";
    with_codegen(src, |codegen| {
        let id = codegen.program.enums.iter().position(|e| e.name == "Link");
        let id = id.expect("the program should declare enum Link");
        let link = Type::intern(TypeKind::Enum(EnumId(id), TypeArgs::NONE));
        let array = Type::intern(TypeKind::Array(link));
        assert_eq!(
            codegen.drop_weight(array),
            3,
            "drop.[Link], release.Link, release.any"
        );
        assert_eq!(
            codegen.box_drop_weight(array),
            Some(2),
            "the glue, release.[Link], then drop.[Link] counts"
        );
        assert_eq!(
            codegen.drop_weight(array),
            3,
            "the box should leave the entry of the array as it was"
        );
        assert_eq!(
            codegen.box_drop_weight(link),
            Some(3),
            "the glue, release.Link, release.any"
        );
        assert_eq!(
            codegen.box_drop_weight(Type::intern(TypeKind::Optional(link))),
            Some(3),
            "a `?` should add no frame"
        );
        assert_eq!(codegen.box_drop_weight(Type::STRING), None);
        assert_eq!(codegen.box_drop_weight(Type::I64), None);
    });
}

/// Codegen asks `counts` for each array type of a program. A generic function can build one array
/// level for each function. So the parser's limit on the nesting of a type does not bound the
/// levels. Each level of `[[...[i64]...]]` must be decided once. The test asks for the levels from
/// the outermost to the innermost, as the drop functions are defined, and the other way.
#[test]
fn counts_should_read_each_level_of_nested_arrays_once() {
    let reads = |levels: usize, outermost_first: bool| {
        let mut reads = 0;
        with_codegen("fn main() {}", |codegen| {
            let mut arrays = vec![Type::intern(TypeKind::Array(Type::I64))];
            for _ in 1..levels {
                let inner = arrays[arrays.len() - 1];
                arrays.push(Type::intern(TypeKind::Array(inner)));
            }
            if outermost_first {
                arrays.reverse();
            }
            deep::PART_READS.set(0);
            for array in arrays {
                assert!(
                    !codegen.counts(array),
                    "an array of numbers should not count"
                );
            }
            reads = deep::PART_READS.get();
        });
        reads
    };
    for outermost_first in [true, false] {
        assert_near_linear(
            reads(100, outermost_first),
            reads(200, outermost_first),
            reads(300, outermost_first),
        );
    }
}

/// The type of the enum named `name` in the program of `codegen`.
fn enum_type(codegen: &Codegen<'_, '_>, name: &str) -> Type {
    let id = codegen
        .program
        .enums
        .iter()
        .position(|e| e.name == name)
        .unwrap_or_else(|| panic!("no enum `{name}` in the program"));
    Type::intern(TypeKind::Enum(EnumId(id), TypeArgs::NONE))
}

/// Counts the fields read by the drop weight walks. Runs `counts` and `drop_weight` on the array
/// of each enum in `src`.
fn weight_reads(src: &str) -> usize {
    let mut reads = 0;
    with_codegen(src, |codegen| {
        deep::PART_READS.set(0);
        for id in 0..codegen.program.enums.len() {
            let ty = Type::intern(TypeKind::Enum(EnumId(id), TypeArgs::NONE));
            let array = Type::intern(TypeKind::Array(ty));
            codegen.counts(array);
            codegen.drop_weight(array);
        }
        reads = deep::PART_READS.get();
    });
    reads
}

/// The source nests `LEVELS` enums, each in the one before: `E0` holds `E1`, and the last holds
/// `[E0]`. The weight and the decision follow the chain one level at a time, so the compiler's
/// stack must not limit the chain length. Without the guard, a debug build overflows a test
/// thread's stack at about 1 700 levels. This chain is about 10 times that.
#[test]
fn drop_weight_should_follow_a_chain_of_enums_longer_than_the_stack() {
    const LEVELS: usize = 20_000;
    let held = |level: usize| match level + 1 {
        next if next == LEVELS => "[E0]".to_string(),
        next => format!("E{next}"),
    };
    let enums = (0..LEVELS)
        .map(|level| format!("enum E{level} {{\n    End\n    To({})\n}}\n", held(level)))
        .collect::<Vec<_>>()
        .concat();
    let src = format!("{enums}fn main() {{\n    let xs: [E0] = []\n    print(xs.len())\n}}\n");
    with_codegen(&src, |codegen| {
        let array = Type::intern(TypeKind::Array(enum_type(codegen, "E0")));
        assert!(codegen.counts(array));
        let frames = u32::try_from(LEVELS).expect("the chain length should fit a u32");
        // `drop.[E0]`, the `release.E` of each level, and the `release.[E0]` of the last.
        assert_eq!(codegen.drop_weight(array), frames + 2);
    });
}

/// The weight of an enum is worked out once for each component. A diamond of enums has two
/// ways from each level to the next, so a walk with no memo reads `2^n` fields. The sizes are
/// small because that walk, run without the memo, is the failure the test shows.
#[test]
fn drop_weight_should_read_the_fields_of_a_diamond_of_enums_linearly() {
    let reads = |levels: usize| {
        let enums = (0..levels)
            .flat_map(|i| {
                ["E", "F"].map(|name| {
                    let (left, right) = if i + 1 == levels {
                        ("[E0]".to_string(), "[E0]".to_string())
                    } else {
                        (format!("E{}", i + 1), format!("F{}", i + 1))
                    };
                    format!("enum {name}{i} {{\n    End\n    L({left})\n    R({right})\n}}\n")
                })
            })
            .collect::<Vec<_>>()
            .concat();
        weight_reads(&format!(
            "{enums}fn main() {{\n    let xs: [E0] = []\n    print(xs.len())\n}}\n"
        ))
    };
    assert_near_linear(reads(6), reads(12), reads(18));
}

/// `Expr` and `Two<Expr>` hold each other, with the box on the field of `Pair`. `Both` holds an
/// `Expr` inline, a link of the component. `Both` also holds a struct `C` outside the component.
/// By hand, the longest chain from `drop.[Expr]` is: `drop.[Expr]`, `release.Expr`, `drain`,
/// `walk.Two`, `release.C`, `release.string`, `drop.string`. That is 7 frames. The walk bound
/// counts `walk` once per member (2). So the weight is 8: `drop.[Expr]` (1), `release.Expr` (1),
/// `drain` (1), `walk` (2), and `C` (3). The inline link adds nothing: otherwise `inline_frames`
/// would ask for its own component.
#[test]
fn drop_weight_should_leave_out_the_inline_links_of_an_enum_component() {
    let src = "struct C {
    _text: string
}

enum Two<T> {
    Both(T, C)
}

enum Expr {
    Lit(i64)
    Pair(Two<Expr>)
}

fn main() {
    let cs: [C] = []
    let es: [Expr] = []
    print(cs.len() + es.len())
}";
    with_codegen(src, |codegen| {
        let c_id = codegen
            .program
            .structs
            .iter()
            .position(|s| s.name == "C")
            .expect("the program should declare struct C");
        let c = Type::intern(TypeKind::Struct(StructId(c_id), TypeArgs::NONE));
        let c_array = Type::intern(TypeKind::Array(c));
        let expr_array = Type::intern(TypeKind::Array(enum_type(codegen, "Expr")));
        assert!(!codegen.counts(c_array));
        assert_eq!(
            codegen.drop_weight(c_array),
            4,
            "drop.[C], release.C, release.string, drop.string"
        );
        assert!(!codegen.counts(expr_array));
        assert_eq!(codegen.drop_weight(expr_array), 8);
    });
}

/// The basic blocks of `body`, a function body from `function_body`: each label with the
/// trimmed instruction lines under it.
fn blocks(body: &str) -> Vec<(&str, Vec<&str>)> {
    let mut blocks: Vec<(&str, Vec<&str>)> = Vec::new();
    // The first line is the rest of the header.
    for line in body.lines().skip(1) {
        if !line.starts_with(' ') && line.contains(':') {
            let label = line.split(':').next().unwrap_or_default();
            blocks.push((label, Vec::new()));
        } else if let Some((_, lines)) = blocks.last_mut().filter(|_| !line.is_empty()) {
            lines.push(line.trim());
        }
    }
    blocks
}

/// The labels that the last instruction of the block `label` of `blocks` can branch to.
fn successors<'a>(blocks: &[(&'a str, Vec<&'a str>)], label: &str) -> Vec<&'a str> {
    let (_, lines) = blocks
        .iter()
        .find(|(name, _)| *name == label)
        .unwrap_or_else(|| panic!("no block {label} in {blocks:?}"));
    successors_of(lines.last().copied().unwrap_or_default())
}

/// The labels of the blocks that can run after the block `label`, with `label` itself.
fn reachable<'a>(blocks: &[(&'a str, Vec<&'a str>)], label: &'a str) -> Vec<&'a str> {
    let mut found = vec![label];
    let mut next = 0;
    while let Some(&current) = found.get(next) {
        next += 1;
        for target in successors(blocks, current) {
            if !found.contains(&target) {
                found.push(target);
            }
        }
    }
    found
}

/// The two targets of the `br i1 <condition>, label %then, label %other` line in `lines`.
fn branch_targets<'a>(lines: &[&'a str], condition: &str) -> [&'a str; 2] {
    let prefix = format!("br i1 {condition}, ");
    let line = lines
        .iter()
        .find(|line| line.starts_with(&prefix))
        .unwrap_or_else(|| panic!("no branch on {condition} in {lines:?}"));
    let mut targets = successors_of(line);
    [targets.remove(0), targets.remove(0)]
}

/// The labels that the branch `line` names.
fn successors_of(line: &str) -> Vec<&str> {
    line.split("label %")
        .skip(1)
        .map(|rest| rest.split([',', ' ']).next().unwrap_or_default())
        .collect()
}

/// The IR of `src` before optimization, with the RC checks off.
fn ir_of(src: &str) -> String {
    let context = Context::create();
    compiled(&context, src).print_to_string().to_string()
}

const DROP_OF_A_ARRAY: &str = "define internal void @\"sisu_rc.drop.[A]\"(ptr";
const CHAIN_THROUGH_AN_ARRAY: &str = "enum A {\n    Node([A])\n    End\n}\nfn main() {\n    let xs: [A] = [A.End]\n    print(xs.len())\n}";

/// The lines of the block `label` of `blocks`.
fn block_lines<'b, 'a>(blocks: &'b [(&'a str, Vec<&'a str>)], label: &str) -> &'b [&'a str] {
    let (_, lines) = (blocks.iter().find(|(name, _)| *name == label))
        .unwrap_or_else(|| panic!("no block {label} in {blocks:?}"));
    lines
}

/// The name of the parameter of the function whose body is `body`, from the rest of its header.
fn parameter_name(body: &str) -> &str {
    let header = body.lines().next().unwrap_or_default();
    header.trim().split(')').next().unwrap_or_default()
}

/// Whether the block `from` of `blocks`, or a block that follows it, has the line `call`. A label
/// that is not a block fails the test.
fn reaches_call<'a>(blocks: &[(&'a str, Vec<&'a str>)], from: &'a str, call: &str) -> bool {
    (reachable(blocks, from).into_iter()).any(|name| block_lines(blocks, name).contains(&call))
}

/// The class `A` holds an array of itself, so the drop of that array counts. The entry block
/// compares the depth with the limit: `icmp uge`. The `true` side calls the function that adds a
/// deferred drop, with the parameter and the address of the drop function, sets the flag of the
/// deferral and returns. The `false` side adds the weight to the depth.
#[test]
fn counting_drop_should_defer_at_the_depth_limit() {
    let ir = ir_of(CHAIN_THROUGH_AN_ARRAY);
    let body = function_body(&ir, DROP_OF_A_ARRAY);
    let blocks = blocks(body);
    let entry = &blocks[0].1;
    let (_, depth, _) = instruction(entry, &|text| {
        text.starts_with("load i64, ptr @sisu_rc.depth")
    })
    .unwrap_or_else(|| panic!("no load of the depth in the entry block of\n{body}"));
    let wanted = format!("icmp uge i64 {depth}, {}", deep::DEPTH_LIMIT);
    let (_, test, _) = instruction(entry, &|text| text == wanted)
        .unwrap_or_else(|| panic!("no `{wanted}` in the entry block of\n{body}"));
    let [full, below] = branch_targets(entry, test);
    let full = block_lines(&blocks, full);
    let defer = format!(
        "call void @sisu_drop_defer(ptr {}, ptr @\"sisu_rc.drop.[A]\")",
        parameter_name(body)
    );
    assert!(
        full.contains(&defer.as_str()),
        "no `{defer}` at the limit in\n{body}"
    );
    let sets_flag = |line: &&str| line.starts_with("store i1 true, ptr @sisu_rc.deferred");
    assert!(
        full.iter().any(sets_flag),
        "no flag set at the limit in\n{body}"
    );
    assert_eq!(
        full.last(),
        Some(&"ret void"),
        "no return at the limit in\n{body}"
    );
    let below = block_lines(&blocks, below);
    let (_, raised, _) = instruction(below, &|text| {
        text.starts_with(&format!("add i64 {depth}, "))
    })
    .unwrap_or_else(|| panic!("no add to the depth below the limit in\n{body}"));
    let store = format!("store i64 {raised}, ptr @sisu_rc.depth");
    assert!(
        below.iter().any(|line| line.starts_with(&store)),
        "no `{store}` below the limit in\n{body}"
    );
}

/// Same program. The exit stores the depth that the entry loaded, and compares that value with 0:
/// `icmp eq`. When the depth is 0, the exit loads the flag of the deferral. When the flag is set,
/// the exit calls the function that empties the queue and clears the flag. No other path calls it.
#[test]
fn counting_drop_should_empty_the_queue_at_depth_zero() {
    let ir = ir_of(CHAIN_THROUGH_AN_ARRAY);
    let body = function_body(&ir, DROP_OF_A_ARRAY);
    let blocks = blocks(body);
    let lines: Vec<&str> = blocks
        .iter()
        .flat_map(|(_, lines)| lines)
        .copied()
        .collect();
    let (_, depth, _) = instruction(&blocks[0].1, &|text| {
        text.starts_with("load i64, ptr @sisu_rc.depth")
    })
    .unwrap_or_else(|| panic!("no load of the depth in the entry block of\n{body}"));
    let wanted = format!("icmp eq i64 {depth}, 0");
    let (_, test, _) = instruction(&lines, &|text| text == wanted)
        .unwrap_or_else(|| panic!("no `{wanted}` in\n{body}"));
    let (_, exit) = blocks
        .iter()
        .find(|(_, lines)| {
            lines
                .iter()
                .any(|line| line.starts_with(&format!("{test} = ")))
        })
        .expect("the block of the test");
    let restore = format!("store i64 {depth}, ptr @sisu_rc.depth");
    assert!(
        exit.iter().any(|line| line.starts_with(&restore)),
        "no `{restore}` in the block of the test in\n{body}"
    );
    let [zero, other] = branch_targets(exit, test);
    let zero = block_lines(&blocks, zero);
    let (_, flag, _) = instruction(zero, &|text| {
        text.starts_with("load i1, ptr @sisu_rc.deferred")
    })
    .unwrap_or_else(|| panic!("no load of the flag at depth 0 in\n{body}"));
    let [set, unset] = branch_targets(zero, flag);
    let drain = "call void @sisu_drop_drain()";
    let set_lines = block_lines(&blocks, set);
    assert!(
        set_lines.contains(&drain),
        "no drain when the flag is set in\n{body}"
    );
    let clears_flag = |line: &&str| line.starts_with("store i1 false, ptr @sisu_rc.deferred");
    assert!(
        set_lines.iter().any(clears_flag),
        "the flag stays set in\n{body}"
    );
    for label in [other, unset] {
        assert!(
            !reaches_call(&blocks, label, drain),
            "{label} drains in\n{body}"
        );
    }
}

/// The `struct Node` of `bench/binary_trees` holds only links of its own cycle, so its release
/// frees its boxes through the iterative drain helper.
#[test]
fn binary_trees_struct_node_release_should_call_drain() {
    let ir = ir_of(include_str!("../../../../bench/binary_trees/main.sisu"));
    let body = function_body(&ir, "define internal void @sisu_rc.release.Node(ptr");
    assert!(body.contains("call void @sisu_rc.drain.Node("), "{body}");
}

/// The element of `[string?]` is not a recursing part. `Kind` and recursive `struct Node` have
/// clear reach flags, so `[Kind]` and `[Node]` are bounded too. None of the drops count.
#[test]
fn bounded_array_drops_should_not_count_the_depth() {
    let ir = ir_of(
        "enum Kind {\n    X\n    Y(i64, string)\n}\nstruct Node {\n    left: Node?\n    right: Node?\n}\nfn main() {\n    let _a: [string?] = []\n    let _b: [Kind] = []\n    let _c: [Node] = []\n}",
    );
    for header in [
        "define internal void @\"sisu_rc.drop.[string?]\"(ptr",
        "define internal void @\"sisu_rc.drop.[Kind]\"(ptr",
        "define internal void @\"sisu_rc.drop.[Node]\"(ptr",
    ] {
        let body = function_body(&ir, header);
        assert!(!body.contains("@sisu_rc.depth"), "{header}\n{body}");
    }
}

/// `param_types` and `split` agree for every kind of value.
///
/// GIVEN a value of each kind: `i64`, `string`, `[i64]`, a struct, `[i64]?` and an `any I`
/// WHEN `param_types` gives the types of its parts, and `split` cuts the value `join` made of
/// parts of those types
/// THEN `split` gives as many parts as `param_types` has types, each of the same LLVM type
#[test]
fn convention_should_give_one_type_per_part() {
    let context = Context::create();
    let src = "interface Shape {\n    fn area(self) -> f64\n}\nstruct Circle: Shape {\n    r: f64\n    fn area(self) -> f64 { self.r }\n}\nfn main() {}";
    let (program, diagnostics) = check_alone(&parse_ok(src), src, &[]);
    let program = program.unwrap_or_else(|| panic!("{diagnostics:?}"));
    let program = crate::mono::instantiate(program).unwrap_or_else(|found| panic!("{found:?}"));
    let machine = target_machine(OptLevel::O0).expect("the host is a target");
    let mir = mir::build(&program);
    let analyses = Analyses::new(&program, &mir, src);
    let unit = Unit::whole(mir.functions.len());
    let mut codegen = Codegen::new(
        &context,
        &program,
        &mir,
        &analyses,
        &unit,
        "test.sisu",
        src,
        &machine,
        OptLevel::O0,
        false,
    );
    codegen.lay_out_types();
    let circle = program
        .structs
        .iter()
        .position(|s| s.name == "Circle")
        .expect("the program should declare `Circle`");
    let shape = program
        .interfaces
        .iter()
        .position(|interface| interface.name == "Shape")
        .expect("the program should declare `Shape`");
    let array = Type::intern(TypeKind::Array(Type::I64));
    let kinds = [
        Type::I64,
        Type::STRING,
        array,
        Type::intern(TypeKind::Struct(StructId(circle), TypeArgs::NONE)),
        Type::optional(array),
        Type::intern(TypeKind::Any(InterfaceId(shape), TypeArgs::NONE)),
    ];
    for ty in kinds {
        let types = codegen.param_types(ty);
        let function = codegen.module.add_function(
            "convention",
            context.void_type().fn_type(&types, false),
            None,
        );
        // `join` may emit instructions, so the builder needs an open block.
        let entry = context.append_basic_block(function, "entry");
        codegen.builder.position_at_end(entry);
        let parts: Vec<_> = function.get_param_iter().collect();
        let split = codegen.split(ty, codegen.join(ty, &parts));
        assert_eq!(split.len(), types.len(), "the parts of {ty:?}");
        for (part, expected) in split.into_iter().zip(types) {
            let part = BasicValueEnum::try_from(part).expect("a part should be a basic value");
            assert_eq!(
                BasicMetadataTypeEnum::from(part.get_type()),
                expected,
                "a part of {ty:?}"
            );
        }
    }
}

/// The value that the function whose trimmed `lines` are given returns: the stored value that a
/// `ret` of a load reads back from its slot, else the value of the `ret` itself.
fn returned_value<'a>(lines: &[&'a str]) -> &'a str {
    let value = lines
        .iter()
        .find_map(|line| line.strip_prefix("ret "))
        .and_then(|ret| ret.rsplit(' ').next())
        .expect("a function should return a value");
    let Some(slot) = defined_by(lines, value)
        .filter(|text| text.starts_with("load "))
        .and_then(|text| operands(text).next())
    else {
        return value;
    };
    lines
        .iter()
        .find_map(|line| {
            let stored = line
                .strip_prefix("store ")?
                .split_once(&format!(", ptr {slot},"))?;
            stored.0.rsplit(' ').next()
        })
        .unwrap_or_else(|| panic!("no store to {slot} in {lines:?}"))
}

/// The `load i64` that reads the length of a string the function builds, when a runtime function
/// wrote it: the pointer of the load, or the base of it, is an argument of a call of a `@sisu_`
/// function. It returns the line of the load.
fn runtime_length_load<'a>(lines: &[&'a str]) -> &'a str {
    let from_runtime = |root: &str| {
        lines.iter().any(|line| {
            line.contains("call ") && line.contains("@sisu_") && operands(line).any(|o| o == root)
        })
    };
    lines
        .iter()
        .filter_map(|line| line.split_once(" = ")?.1.strip_prefix("insertvalue "))
        .filter_map(|text| match after_type(text)[..] {
            // The length word of a string: `insertvalue { ptr, ptr, i64 } %v, i64 %length, 2`.
            [_, put, "2"] => put.strip_prefix("i64 "),
            _ => None,
        })
        .find_map(|length| {
            let line = lines
                .iter()
                .find(|l| l.starts_with(&format!("{length} = ")))?;
            let load = line.split_once(" = ")?.1.strip_prefix("load i64, ptr ")?;
            let pointer = operands(load).next()?;
            let root = defined_by(lines, pointer)
                .filter(|t| t.starts_with("getelementptr "))
                .and_then(|t| operands(t).next())
                .unwrap_or(pointer);
            from_runtime(root).then_some(*line)
        })
        .unwrap_or_else(|| panic!("no load of a length from the runtime in {lines:?}"))
}

/// The three compares of a range index, in the order of the checks: `s < 0`, `e > len`, and
/// `s > e`; the lines of `body` that hold them, in order.
fn range_checks(body: &str) -> Vec<&str> {
    body.lines()
        .map(str::trim)
        .filter(|line| line.contains("icmp s"))
        .collect()
}

/// A range index runs its checks before it builds the value, and allocates nothing: the value is
/// the base's block, a moved `data`, and the difference of the bounds.
///
/// ```text
/// GIVEN `xs[a..b]` of an array parameter and two bounds
/// WHEN it is compiled without optimization
/// THEN it compares `a < 0`, then `b > len`, then `a > b`, all before the length and the data of
/// the new value, every failure reaches `sisu_panic_range`, and it calls `sisu_alloc` never
/// ```
#[test]
fn slice_should_check_the_range_before_it_builds_the_value() {
    let ir = ir_of("fn f(xs: [i64], a: i64, b: i64) -> [i64] {\n    xs[a..b]\n}\nfn main() {}");
    let body = function_body(&ir, "@sisu.f(");
    let checks = range_checks(body);
    let predicates: Vec<&str> = checks
        .iter()
        .map(|line| line.split_whitespace().nth(3).unwrap_or_default())
        .collect();
    assert_eq!(predicates, ["slt", "sgt", "sgt"], "{body}");
    // The start against 0 first.
    assert!(checks[0].ends_with(", 0"), "{body}");
    let lines: Vec<&str> = body.lines().map(str::trim).collect();
    let line_of = |value: &str| {
        let prefix = format!("{value} = ");
        lines
            .iter()
            .position(|line| line.starts_with(&prefix))
            .unwrap_or_else(|| panic!("no {value} in\n{body}"))
    };
    let last = (lines.iter())
        .rposition(|line| line.contains("icmp s"))
        .unwrap_or_else(|| panic!("no compare in\n{body}"));
    // The new length and the new `data` are words of the returned value, and come after the last
    // check.
    let returned = returned_value(&lines);
    let (length, data) = (
        element(&lines, returned, "2"),
        element(&lines, returned, "1"),
    );
    let length_text = defined_by(&lines, length).unwrap_or_default();
    let data_text = defined_by(&lines, data).unwrap_or_default();
    assert!(length_text.starts_with("sub nuw i64 "), "{body}");
    assert!(
        data_text.starts_with("getelementptr inbounds i64, ptr "),
        "{body}"
    );
    assert!(line_of(length) > last, "{body}");
    assert!(line_of(data) > last, "{body}");
    assert_eq!(
        body.matches("call void @sisu_panic_range(").count(),
        3,
        "{body}"
    );
    assert!(!body.contains("@sisu_alloc("), "{body}");
}

/// `..=` compares `b >= len` before it adds one to `b`, so `i64::MAX` cannot overflow; a missing
/// start has no `s < 0` check and a missing end has no `e > len` check.
///
/// ```text
/// GIVEN `xs[a..=b]`, `xs[..b]` and `xs[a..]`
/// WHEN they are compiled without optimization
/// THEN the first compares `sge` on its end before an `add nsw`, the second has no negative-start
/// compare, and the third has no compare of its end with the length
/// ```
#[test]
fn slice_should_skip_the_checks_of_a_missing_bound() {
    let ir = ir_of(
        "fn inclusive(xs: [i64], a: i64, b: i64) -> [i64] { xs[a..=b] }\nfn no_start(xs: [i64], b: i64) -> [i64] { xs[..b] }\nfn no_end(xs: [i64], a: i64) -> [i64] { xs[a..] }\nfn main() {}",
    );
    let inclusive = function_body(&ir, "@sisu.inclusive(");
    let predicates = |body: &str| -> Vec<String> {
        range_checks(body)
            .iter()
            .map(|line| {
                line.split_whitespace()
                    .nth(3)
                    .unwrap_or_default()
                    .to_string()
            })
            .collect()
    };
    assert_eq!(predicates(inclusive), ["slt", "sge", "sgt"], "{inclusive}");
    let compare = inclusive
        .find("icmp sge")
        .expect("an inclusive end compares sge");
    let add = inclusive
        .find("add nsw")
        .expect("an inclusive end adds one");
    assert!(compare < add, "{inclusive}");
    let no_start = function_body(&ir, "@sisu.no_start(");
    assert_eq!(predicates(no_start), ["sgt", "sgt"], "{no_start}");
    let no_end = function_body(&ir, "@sisu.no_end(");
    assert_eq!(predicates(no_end), ["slt", "sgt"], "{no_end}");
}

/// A copy of a shared array holds only the value: a block of the value's length, copied from the
/// value's first element, not a block of the header's length copied from the block's first.
///
/// ```text
/// GIVEN the helper that makes an array unique
/// WHEN it is compiled
/// THEN it copies from the value's `data`, sizes the copy by the value's `len`, and reads no
/// header of the old block but its count
/// ```
#[test]
fn copy_on_write_should_copy_only_the_value() {
    let ir = ir_of(
        "fn f(xs: [i64]) -> [i64] {\n    let mut ys = xs\n    ys[0] = 1\n    ys\n}\nfn main() {}",
    );
    let body = function_body(&ir, "define internal void @\"sisu_rc.unique.[i64]\"(ptr");
    let lines: Vec<&str> = body.lines().map(str::trim).collect();
    // The word of the old value that `name` takes: `extractvalue { ptr, ptr, i64 } %v, <word>`.
    let word_of = |name: &str| {
        let text = defined_by(&lines, name).unwrap_or_else(|| panic!("no {name} in\n{body}"));
        assert!(
            text.starts_with("extractvalue { ptr, ptr, i64 } "),
            "{body}"
        );
        text.rsplit(", ").next().unwrap_or_default()
    };
    // The copy reads the value's data, word 1.
    let copy = lines
        .iter()
        .find(|line| line.starts_with("call void @llvm.memcpy"))
        .unwrap_or_else(|| panic!("no copy in\n{body}"));
    let from = copy
        .split("ptr align 8 ")
        .nth(2)
        .and_then(|rest| rest.split(',').next())
        .unwrap_or_else(|| panic!("no source in {copy}"));
    assert_eq!(word_of(from), "1", "{body}");
    // The size of the copy comes from the value's length, word 2.
    let size = lines
        .iter()
        .find_map(|line| line.contains("= mul nuw i64 ").then_some(*line))
        .unwrap_or_else(|| panic!("no size in\n{body}"));
    let length = size
        .split("mul nuw i64 ")
        .nth(1)
        .and_then(|rest| rest.split(',').next())
        .unwrap_or_else(|| panic!("no length in {size}"));
    assert_eq!(word_of(length), "2", "{body}");
    // The header of the old block is read for the count only: no header field is addressed from
    // a pointer that the slot's first word gives, loaded straight from the slot or through its
    // address.
    let slot = parameters(body)[0];
    let old_blocks: Vec<&str> = lines
        .iter()
        .filter_map(|line| {
            let (value, text) = line.split_once(" = ")?;
            let loaded = text.strip_prefix("load ptr, ptr ")?;
            let from = operands(loaded).next()?;
            let first_word = from == slot
                || defined_by(&lines, from).is_some_and(|t| {
                    t.starts_with("getelementptr ")
                        && t.ends_with("i32 0, i32 0")
                        && operands(t).next() == Some(slot)
                });
            first_word.then_some(value)
        })
        .collect();
    assert!(!old_blocks.is_empty(), "{body}");
    let header = lines.iter().any(|line| {
        line.contains("getelementptr ")
            && line.contains("{ i64, i64, i64 }, ptr ")
            && operands(line).any(|o| old_blocks.contains(&o))
    });
    assert!(!header, "{body}");
}

/// A length that comes from the runtime is loaded from a slot or a sink, and carries the facts of
/// a length: `!range [0, 2^63)` and `!noundef`. Without them the length of a line, of a text a
/// sink wrote or of a program argument would lose the facts that an array's length has.
///
/// ```text
/// GIVEN a line read, an interpolation of an array, and the arguments of the program
/// WHEN each is compiled
/// THEN the load of its length is marked `!range` and `!noundef`
/// ```
#[test]
fn a_length_from_the_runtime_should_carry_the_facts_of_a_length() {
    let marked = |src: &str, function: &str| {
        let ir = ir_of(src);
        let body = function_body(&ir, function);
        let lines: Vec<&str> = body.lines().map(str::trim).collect();
        let load = runtime_length_load(&lines);
        assert!(
            load.contains("!range ") && load.contains("!noundef "),
            "{load}"
        );
    };
    marked(
        "fn main() {\n    print(read_line() ?? \"\")\n}",
        "@sisu.main(",
    );
    marked("fn main() {\n    print(\"{[1, 2]}\")\n}", "@sisu.main(");
    marked(
        "fn main(args: [string]) {\n    print(args.len())\n}",
        "define i32 @main(",
    );
}

/// The in-out slot of a call is an `alloca` in the entry block, as every `alloca` is: one in a
/// loop body would grow the stack on every iteration. The test follows the pointer that the call
/// passes for the `mut` argument to its `alloca`, so it does not depend on the slot's name.
///
/// ```text
/// GIVEN `set(mut xs)` called in a `while` loop of `main`
/// WHEN the module is compiled, before optimization
/// THEN the call is not in the entry block of `main`
/// AND the pointer that it passes is an `alloca` in the entry block
/// ```
#[test]
fn out_slot_should_be_in_the_entry_block() {
    let context = Context::create();
    let ir = compiled(
        &context,
        "fn set(mut xs: [i64]) {\n    xs[0] = 9\n}\n\
         fn main() {\n    let mut xs = [1, 2]\n    let mut i = 0\n    while i < 3 {\n        set(mut xs)\n        i += 1\n    }\n    print(xs)\n}",
    )
    .print_to_string()
    .to_string();
    let main = function_body(&ir, "define internal void @sisu.main()");
    let lines: Vec<&str> = main.lines().collect();
    // A label is a line that does not start with a space; the first block ends at the second.
    let entry_end = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| !line.starts_with(' ') && line.contains(':'))
        .nth(1)
        .unwrap_or_else(|| panic!("the loop is in blocks after the entry block:\n{main}"))
        .0;
    let (call, line) = lines
        .iter()
        .enumerate()
        .find(|(_, line)| line.contains("call void @sisu.set("))
        .unwrap_or_else(|| panic!("no call of `set` in\n{main}"));
    assert!(call >= entry_end, "the call should be in the loop:\n{main}");
    let out = line
        .trim_end_matches(')')
        .rsplit(", ")
        .next()
        .and_then(|last| last.split_whitespace().last())
        .unwrap_or_else(|| panic!("no out argument in {line}"));
    let slot = lines
        .iter()
        .position(|line| line.trim_start().starts_with(&format!("{out} = alloca ")))
        .unwrap_or_else(|| {
            panic!("the out argument {out} should be an `alloca` of `main`:\n{main}")
        });
    assert!(
        slot < entry_end,
        "the out slot should be in the entry block:\n{main}"
    );
}

/// The parameters of the function that starts with `header` in `ir`, as `<type> <name>` texts,
/// without the `range` attribute of an array's length.
fn header_params(ir: &str, header: &str) -> Vec<String> {
    let (_, rest) = ir
        .split_once(header)
        .unwrap_or_else(|| panic!("no {header} in\n{ir}"));
    let rest = rest.replace(" range(i64 0, -9223372036854775808)", "");
    let mut depth = 0usize;
    let end = rest
        .char_indices()
        .find_map(|(idx, ch)| match ch {
            '(' => {
                depth += 1;
                None
            }
            ')' if depth == 0 => Some(idx),
            ')' => {
                depth -= 1;
                None
            }
            _ => None,
        })
        .expect("the header should close");
    rest[..end].split(", ").map(str::to_string).collect()
}

/// A prelude function with a `mut` parameter takes its in-out pointer in the parameter's own
/// position and its caller's location last. The call passes them in that order, and the function
/// mutates through the in-out pointer.
#[test]
fn prelude_mut_call_should_pass_the_out_pointer_before_the_report_site() {
    let context = Context::create();
    let ir = compiled(
        &context,
        "fn main() {\n    let mut x = 3\n    let old = exchange(mut x, 5)\n    print(old + x)\n}",
    )
    .print_to_string()
    .to_string();
    // The in-out pointer, the new value, then the location of the call.
    let main = function_body(&ir, "define internal void @sisu.main()");
    let call = main
        .lines()
        .find(|line| line.contains("call i64 @\"sisu.exchange<i64>\"("))
        .unwrap_or_else(|| panic!("no call of `exchange` in\n{main}"));
    let (_, args) = call.split_once("exchange<i64>\"(").expect("the call opens");
    let args: Vec<&str> = args.trim_end_matches(')').split(", ").collect();
    let kinds: Vec<&str> = args
        .iter()
        .map(|arg| arg.split_whitespace().next().unwrap_or_default())
        .collect();
    assert_eq!(kinds, ["ptr", "i64", "ptr", "i64"], "{call}");
    let slot = args[0].trim_start_matches("ptr ");
    assert!(
        main.lines()
            .any(|line| line.trim_start().starts_with(&format!("{slot} = alloca "))),
        "the in-out pointer {slot} should be an `alloca` of `main`:\n{main}"
    );
    assert!(args[2].starts_with("ptr @report.text"), "{call}");
    // The call starts at `exchange`, on line 3, column 15 of the source.
    let location = "test.sisu:3:15";
    assert!(ir.contains(&format!("c\"{location}\\00\"")), "{ir}");
    assert_eq!(args[3], format!("i64 {}", location.len()), "{call}");
    // The function declares the same order, and stores the new value through its in-out pointer.
    let header = "define internal i64 @\"sisu.exchange<i64>\"(";
    let params = header_params(&ir, header);
    let kinds: Vec<&str> = params
        .iter()
        .map(|param| param.split_whitespace().next().unwrap_or_default())
        .collect();
    assert_eq!(kinds, ["ptr", "i64", "ptr", "i64"], "{params:?}");
    let slot = params[0]
        .rsplit(' ')
        .next()
        .expect("a parameter has a name");
    let body = function_body(&ir, header);
    assert!(
        body.lines().any(|line| line
            .trim_start()
            .ends_with(&format!(", ptr {slot}, align 8"))),
        "`exchange` should store through its in-out pointer {slot}:\n{body}"
    );
}

/// The body of a prelude function with a `mut` parameter reads its caller's location from the
/// last two parameters. Those parameters follow the in-out pointer.
#[test]
fn prelude_mut_function_should_report_the_location_that_follows_its_out_pointer() {
    let context = Context::create();
    let ir = compiled_over(
        &context,
        "fn zero(mut xs: [i64]) {\n    xs[0] = 0\n}\n",
        "fn main() {\n    let mut xs = [1]\n    zero(mut xs)\n    print(xs)\n}",
        false,
        |_| {},
    )
    .print_to_string()
    .to_string();
    let header = "define internal void @sisu.zero(";
    let params = header_params(&ir, header);
    // The `mut` array is one in-out pointer, followed by the caller's location.
    let [slot, at, at_len] = &params[..] else {
        panic!("`zero` should take one in-out pointer and the location: {params:?}");
    };
    let name = |param: &String| param.rsplit(' ').next().unwrap_or_default().to_string();
    let (slot, at, at_len) = (name(slot), name(at), name(at_len));
    let body = function_body(&ir, header);
    let bounds = format!("call void @sisu_panic_bounds(ptr {at}, i64 {at_len}, i64 ");
    assert!(body.contains(&bounds), "{bounds} in\n{body}");
    assert!(!body.contains(&format!("ptr {slot}, i64")), "{body}");
}

/// The table entry of a requirement with a `mut` parameter takes an in-out pointer in that
/// parameter's position and forwards it to the method. The call through the table passes the
/// caller's `alloca`, and the indirect function type has `ptr` in that position.
///
/// ```text
/// GIVEN `interface Filler { fn fill(self, mut xs: [i64]) }`, a struct `Nines` whose `fill` has
///   the `mut` parameter, and a `main` that calls `fill` on an `any Filler` with `mut xs`
/// WHEN the module is compiled, before optimization
/// THEN the entry glue of `Nines.fill` has an in-out `ptr` parameter for `mut xs`
/// AND it forwards that parameter to the method
/// AND the call through the table in `main` passes an `alloca` of `main` in that position
/// ```
#[test]
fn entry_glue_should_pass_the_out_pointer() {
    let context = Context::create();
    let ir = compiled(
        &context,
        "interface Filler {\n    fn fill(self, mut xs: [i64])\n}\n\
         struct Nines: Filler {\n    fn fill(self, mut xs: [i64]) {\n        xs[0] = 9\n    }\n}\n\
         fn main() {\n    let mut xs = [0]\n    let f: any Filler = Nines()\n    f.fill(mut xs)\n    print(xs)\n}",
    )
    .print_to_string()
    .to_string();
    let header = ir
        .lines()
        .find(|line| line.starts_with("define ") && line.contains("@sisu_any.entry.Nines"))
        .unwrap_or_else(|| panic!("no entry glue of `Nines.fill` in\n{ir}"));
    let params = header
        .split_once('(')
        .and_then(|(_, rest)| rest.rsplit_once(')'))
        .map_or("", |(params, _)| params);
    let last = params
        .rsplit(", ")
        .next()
        .unwrap_or_else(|| panic!("no parameters in {header}"));
    let (kind, out) = last.split_once(' ').unwrap_or((last, ""));
    assert_eq!(
        kind, "ptr",
        "the `mut` parameter should be an in-out pointer: {header}"
    );
    let out = out.rsplit(' ').next().unwrap_or(out);
    let glue = function_body(&ir, header);
    let call = glue
        .lines()
        .find(|line| line.contains("call ") && line.contains("@sisu.Nines"))
        .unwrap_or_else(|| panic!("no call of the method in\n{glue}"));
    assert!(
        call.trim_end().ends_with(&format!("ptr {out})")),
        "the glue should forward {out}: {call}\n{glue}"
    );
    let main = function_body(&ir, "define internal void @sisu.main()");
    let dyn_call = main
        .lines()
        .find(|line| line.contains("call void %"))
        .unwrap_or_else(|| panic!("no call through the table in\n{main}"));
    let slot = dyn_call
        .trim_end_matches(')')
        .rsplit(", ")
        .next()
        .and_then(|last| last.strip_prefix("ptr "))
        .unwrap_or_else(|| panic!("the call should pass a pointer last: {dyn_call}"));
    assert!(
        main.lines()
            .any(|line| line.trim_start().starts_with(&format!("{slot} = alloca "))),
        "{slot} should be an `alloca` of `main`:\n{main}"
    );
}

/// Returns `(line_index, ptr_arg)` for each call to `helper` with one `ptr` argument in `body`.
fn ptr_calls<'a>(body: &'a str, helper: &str) -> Vec<(usize, &'a str)> {
    let prefix = format!("call void @{helper}(ptr ");
    body.lines()
        .enumerate()
        .filter_map(|(idx, line)| {
            let (_, rest) = line.split_once(&prefix)?;
            let arg = rest.split_once(')')?.0;
            Some((idx, arg))
        })
        .collect()
}

/// Checks that `body` stores `param` (`<ty> <ssa>`) into `slot` before line `retain_line`.
fn assert_stored_before(body: &str, param: &str, slot: &str, retain_line: usize) {
    let expected = format!("store {param}, ptr {slot}");
    let stored = body
        .lines()
        .enumerate()
        .take(retain_line)
        .any(|(_, line)| line.contains(&expected));
    assert!(
        stored,
        "expected `{expected}` before line {retain_line} in:\n{body}"
    );
}

/// Extracts the trailing SSA name from an LLVM parameter declaration.
fn param_ssa(param: &str) -> &str {
    param.rsplit(' ').next().unwrap_or_default()
}

/// Checks entry glue for a single owned plain `Token: NoCopy` parameter.
fn assert_plain_nocopy_entry_retain(context: &Context) {
    let ir = compiled(
        context,
        "struct Token: NoCopy { name: string }\n\
         fn sink(t: Token, n: i64) -> i64 { print(t.name); n }\n\
         interface Worker { fn work(self, t: Token) -> i64 }\n\
         struct W: Worker {\n\
             fn work(self, t: Token) -> i64 { sink(t, if t.name.len() > 0 { 1 } else { 2 }) }\n\
         }\n\
         fn main() {\n\
             let w: any Worker = W()\n\
             let t = Token(name: \"a\")\n\
             print(w.work(t))\n\
         }",
    )
    .print_to_string()
    .to_string();
    let header = "define internal i64 @sisu_any.entry.W.work(";
    let params = header_params(&ir, header);
    assert_eq!(params.len(), 2, "{params:?}");
    let glue = function_body(&ir, header);
    let retains = ptr_calls(glue, "sisu_rc.retain.Token");
    assert_eq!(retains.len(), 1, "expected one Token retain in:\n{glue}");
    let (retain_line, slot) = retains[0];
    let call_line = glue
        .lines()
        .position(|line| line.contains("call i64 @sisu.W.work("))
        .unwrap_or_else(|| panic!("no call to @sisu.W.work in:\n{glue}"));
    assert!(
        retain_line < call_line,
        "retain should precede call in:\n{glue}"
    );
    assert_stored_before(glue, &params[1], slot, retain_line);
    assert!(
        !glue.contains("@sisu_rc.release.Token"),
        "entry glue should not release Token:\n{glue}"
    );
}

/// Checks entry glue for mixed owned, borrowed, `mut`, and `move` parameters.
fn assert_mixed_entry_retain(context: &Context) {
    let ir = compiled(
        context,
        "struct Token: NoCopy { name: string }\n\
         fn sink(t: Token, n: i64) -> i64 { print(t.name); n }\n\
         fn sink_str(s: string, n: i64) -> i64 { print(s); n }\n\
         interface Mixed { fn mix(self, a: Token, b: string, mut c: Token, move d: Token, e: Token, f: string) -> i64 }\n\
         struct W: Mixed {\n\
             fn mix(self, a: Token, b: string, mut c: Token, move d: Token, e: Token, f: string) -> i64 {\n\
                 let n = sink(a, if a.name.len() > 0 { 1 } else { 2 })\n\
                 let m = sink_str(f, if f.len() > 0 { 1 } else { 2 })\n\
                 c.name = c.name + \"!\"\n\
                 n + m + b.len() + d.name.len() + e.name.len()\n\
             }\n\
         }\n\
         fn main() {\n\
             let w: any Mixed = W()\n\
             let a = Token(name: \"a\")\n\
             let mut c = Token(name: \"c\")\n\
             let d = Token(name: \"d\")\n\
             let e = Token(name: \"e\")\n\
             print(w.mix(a, \"b\", mut c, move d, e, \"f\"))\n\
             print(c.name)\n\
         }",
    )
    .print_to_string()
    .to_string();
    let header = "define internal i64 @sisu_any.entry.W.mix(";
    let params = header_params(&ir, header);
    assert_eq!(params.len(), 11, "{params:?}");
    let glue = function_body(&ir, header);
    let retains = ptr_calls(glue, "sisu_rc.retain.Token");
    assert_eq!(retains.len(), 1, "expected one Token retain in:\n{glue}");
    let (retain_line, slot) = retains[0];
    let call_line = glue
        .lines()
        .position(|line| line.contains("call i64 @sisu.W.mix("))
        .unwrap_or_else(|| panic!("no call to @sisu.W.mix in:\n{glue}"));
    assert!(
        retain_line < call_line,
        "retain should precede call in:\n{glue}"
    );
    assert_stored_before(glue, &params[1], slot, retain_line);
    for other in [&params[5], &params[6], &params[7]] {
        let bad = format!("store {other}, ptr {slot}");
        assert!(
            !glue.contains(&bad),
            "glue should not retain {other}:\n{glue}"
        );
    }
    assert!(
        !glue.contains("@sisu_rc.retain.string"),
        "entry glue should not retain an owned string:\n{glue}"
    );
    let releases = ptr_calls(glue, "sisu_rc.release.string");
    assert_eq!(releases.len(), 1, "expected one string release in:\n{glue}");
    assert!(
        releases[0].0 > call_line,
        "string release should follow call in:\n{glue}"
    );
    assert!(
        !glue.contains("@sisu_rc.release.Token"),
        "entry glue should not release Token:\n{glue}"
    );
}

/// Checks entry glue for a wide (> 256-byte) owned plain `Big: NoCopy` parameter.
fn assert_wide_nocopy_entry_retain(context: &Context) {
    let ir = compiled(
        context,
        "struct Pad { a: i64; _b: i64; _c: i64; _d: i64; _e: i64; _f: i64; _g: i64; _h: i64 }\n\
         struct Big: NoCopy { name: string; p1: Pad; p2: Pad; p3: Pad; p4: Pad }\n\
         fn sink(b: Big, n: i64) -> i64 { print(b.name); b.p1.a + b.p2.a + b.p3.a + b.p4.a + n }\n\
         interface BigWorker { fn work(self, b: Big) -> i64 }\n\
         struct W: BigWorker {\n\
             fn work(self, b: Big) -> i64 { sink(b, if b.name.len() > 0 { 1 } else { 2 }) }\n\
         }\n\
         fn pad() -> Pad { Pad(a: 1, _b: 0, _c: 0, _d: 0, _e: 0, _f: 0, _g: 0, _h: 0) }\n\
         fn main() {\n\
             let w: any BigWorker = W()\n\
             let b = Big(name: \"big\", p1: pad(), p2: pad(), p3: pad(), p4: pad())\n\
             print(w.work(b))\n\
         }",
    )
    .print_to_string()
    .to_string();
    let header = "define internal i64 @sisu_any.entry.W.work(";
    let params = header_params(&ir, header);
    assert_eq!(params.len(), 2, "{params:?}");
    assert!(
        params[1].starts_with("ptr "),
        "wide Big parameter should pass by pointer: {params:?}"
    );
    let big = param_ssa(&params[1]);
    let glue = function_body(&ir, header);
    let retains = ptr_calls(glue, "sisu_rc.retain.Big");
    assert_eq!(retains.len(), 1, "expected one Big retain in:\n{glue}");
    assert_eq!(
        retains[0].1, big,
        "wide retain should pass incoming pointer {big} directly:\n{glue}"
    );
    let call_line = glue
        .lines()
        .position(|line| line.contains("call i64 @sisu.W.work("))
        .unwrap_or_else(|| panic!("no call to @sisu.W.work in:\n{glue}"));
    assert!(
        retains[0].0 < call_line,
        "wide retain should precede call in:\n{glue}"
    );
    assert!(
        !glue.contains("alloca "),
        "wide retain should not copy into an alloca:\n{glue}"
    );
    assert!(
        !glue.contains("@sisu_rc.release.Big"),
        "entry glue should not release Big:\n{glue}"
    );
}

/// Table entry glue retains an owned plain `NoCopy` counted parameter before calling the method.
/// It does not retain `mut`, `move`, borrowed `NoCopy`, or copyable parameters.
///
/// ```text
/// GIVEN `any` methods with owned plain `Token: NoCopy`, mixed, and wide `Big: NoCopy` parameters
/// WHEN each module is compiled before optimization
/// THEN each entry glue retains only the owned plain `NoCopy` parameter before calling the method
/// AND the mixed glue releases the borrowed `string` after the call and never releases `Token`
/// AND the wide `Big` glue retains the incoming pointer directly without an `alloca` copy
/// ```
#[test]
fn entry_glue_should_retain_owned_plain_nocopy_param_only() {
    let context = Context::create();
    assert_plain_nocopy_entry_retain(&context);
    assert_mixed_entry_retain(&context);
    assert_wide_nocopy_entry_retain(&context);
}

/// ```gherkin
/// GIVEN `interface K { fn add(mut self) }` and a struct `S: K` with `count: i64`
/// WHEN `main` calls `a.add()` on `let mut a: any K = S(count: 0)`
/// THEN `main` calls `@sisu_any.unique` out of line before the indirect call
/// AND `@sisu_any.unique` carries `noinline`, compares the box count against 1, and drops no old
/// box on copy
/// AND the entry glue of `S.add` takes no out pointer for `self`, allocates no `self.out`,
/// and passes the box field pointer directly to `S.add`
/// ```
#[test]
fn mut_self_dyn_call_should_call_any_unique_with_fast_path() {
    let context = Context::create();
    let ir = compiled(
        &context,
        "interface K {\n    fn add(mut self)\n    fn n(self) -> i64\n}\n\
         struct S: K {\n    count: i64\n    fn add(mut self) { self.count += 1 }\n    fn n(self) -> i64 { self.count }\n}\n\
         fn main() {\n    let mut a: any K = S(count: 0)\n    a.add()\n    print(a.n())\n}",
    )
    .print_to_string()
    .to_string();
    let main = function_body(&ir, "define internal void @sisu.main()");
    let unique_pos = main
        .find("@sisu_any.unique(")
        .unwrap_or_else(|| panic!("expected call to @sisu_any.unique in\n{main}"));
    let dyn_pos = main
        .find("call void %")
        .unwrap_or_else(|| panic!("expected indirect call in\n{main}"));
    assert!(
        unique_pos < dyn_pos,
        "@sisu_any.unique should run before the indirect call:\n{main}"
    );
    let unique_header = ir
        .lines()
        .find(|line| line.starts_with("define ") && line.contains("@sisu_any.unique("))
        .unwrap_or_else(|| panic!("no @sisu_any.unique definition in\n{ir}"));
    let unique_group = unique_header
        .rsplit_once('#')
        .and_then(|(_, rest)| rest.split_whitespace().next())
        .unwrap_or_else(|| {
            panic!("expected attribute group on @sisu_any.unique:\n{unique_header}")
        });
    let unique_attrs = ir
        .lines()
        .find(|line| line.starts_with(&format!("attributes #{unique_group} =")))
        .unwrap_or_else(|| panic!("no attributes #{unique_group} in\n{ir}"));
    assert!(
        unique_attrs.contains("noinline"),
        "@sisu_any.unique should carry noinline:\n{unique_attrs}"
    );
    let unique_body = function_body(&ir, unique_header);
    assert!(
        unique_body.contains("icmp eq i64 ") && unique_body.contains(", 1"),
        "@sisu_any.unique should check count == 1:\n{unique_body}"
    );
    assert!(
        !unique_body.contains("@sisu_any.release("),
        "@sisu_any.unique should decrement count directly, not call @sisu_any.release:\n{unique_body}"
    );
    let glue_header = ir
        .lines()
        .find(|line| line.starts_with("define ") && line.contains("@sisu_any.entry.S.add"))
        .unwrap_or_else(|| panic!("no @sisu_any.entry.S.add in\n{ir}"));
    let glue_params = glue_header
        .split_once('(')
        .and_then(|(_, rest)| rest.rsplit_once(')'))
        .map_or("", |(params, _)| params);
    assert_eq!(
        glue_params.split(',').count(),
        1,
        "entry glue should take only the data pointer, not an out pointer for self: {glue_header}"
    );
    let glue_body = function_body(&ir, glue_header);
    assert!(
        !glue_body.contains("@sisu_rc.retain"),
        "mut self entry glue should move out of the unique box with no retain:\n{glue_body}"
    );
    assert!(
        !glue_body.contains("alloca "),
        "mut self entry glue should pass the box field directly, not a self.out alloca:\n{glue_body}"
    );
    assert!(
        glue_body.contains("call void @sisu.S.add(") && glue_body.contains("ptr %boxed)"),
        "mut self entry glue should pass the boxed field pointer to S.add:\n{glue_body}"
    );
}

/// A program of more than four functions with a struct, a generic function and an `any` value.
/// `Idle` is a struct that no function uses; `Lone` is a struct that only `use_lone` uses. `Shape`
/// inherits `Named`, so the table of `Circle` for `Shape` has inherited tables.
const UNIT_SOURCE: &str = "interface Named {
    fn title(self) -> string
}
interface Shape: Named {
    fn area(self) -> i64
}
struct Circle: Shape {
    r: i64
    fn title(self) -> string { \"circle\" }
    fn area(self) -> i64 { self.r }
}
struct Lone {
    v: [i64]
}
struct Idle {
    v: [i64]
}
fn id<T>(x: T) -> T { x }
fn use_lone(n: i64) -> i64 {
    let l = Lone(v: [n])
    l.v.len()
}
fn show_shape(s: any Shape) -> i64 {
    print(s.title())
    s.area()
}
fn main() {
    let s: any Shape = Circle(r: id(2))
    print(show_shape(s) + use_lone(3))
}";

/// The modules of the `count` codegen units of `src`, each verified.
fn compiled_units<'ctx>(context: &'ctx Context, src: &str, count: usize) -> Vec<Module<'ctx>> {
    compiled_units_at(context, src, count, OptLevel::O0)
}

/// `compiled_units` for the level `level`, which decides the copies of small functions.
fn compiled_units_at<'ctx>(
    context: &'ctx Context,
    src: &str,
    count: usize,
    level: OptLevel,
) -> Vec<Module<'ctx>> {
    let program = parse_ok(src);
    let (program, diagnostics) = crate::check::check(
        &program,
        &crate::front_end::prelude_program(crate::front_end::PRELUDE_SOURCE),
        src,
        &[],
    );
    let program = program.unwrap_or_else(|| panic!("{diagnostics:?}"));
    let program = crate::mono::instantiate(program).unwrap_or_else(|found| panic!("{found:?}"));
    let mir = mir::build(&program);
    let machine = target_machine(level).expect("the host is a target");
    let analyses = Analyses::new(&program, &mir, src);
    units::split(&mir, &program, Some(count), level)
        .iter()
        .map(|unit| {
            let module = compile_unit(
                context,
                &program,
                &mir,
                &analyses,
                unit,
                "test.sisu",
                src,
                &machine,
                level,
                false,
                CompileMode::Program,
                0,
            );
            if let Err(e) = module.verify() {
                panic!("unit {}: {e}\n{}", unit.index, module.print_to_string());
            }
            module
        })
        .collect()
}

/// Whether `module` defines the function `name`: it has a body.
fn has_body(module: &Module<'_>, name: &str) -> bool {
    module
        .get_function(name)
        .is_some_and(|function| function.count_basic_blocks() > 0)
}

/// The places of the modules that define the function `name`.
fn definers(modules: &[Module<'_>], name: &str) -> Vec<usize> {
    (0..modules.len())
        .filter(|&at| has_body(&modules[at], name))
        .collect()
}

/// The names of the globals of `module` that begin with `prefix`.
fn global_names(module: &Module<'_>, prefix: &str) -> Vec<String> {
    module
        .get_globals()
        .map(|global| global.get_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(prefix))
        .collect()
}

/// Whether `module` uses the function `name`: some instruction calls or refers to it. The
/// declaration or the body of the function itself does not count.
fn uses(module: &Module<'_>, name: &str) -> bool {
    let reference = format!("@{name}");
    module.print_to_string().to_string().lines().any(|line| {
        let uses_it = line.match_indices(&reference).any(|(at, _)| {
            !line[at + reference.len()..]
                .starts_with(|c: char| c.is_alphanumeric() || matches!(c, '.' | '_' | ':'))
        });
        uses_it && !line.starts_with("define ") && !line.starts_with("declare ")
    })
}

/// The methods that the `any` table of `UNIT_SOURCE` calls: the functions that a helper of any
/// unit may call, so that they are always external.
const UNIT_SOURCE_PINNED: [&str; 2] = ["sisu.Circle.title", "sisu.Circle.area"];

#[test]
fn split_units_should_define_each_function_once() {
    let context = Context::create();
    let modules = compiled_units(&context, UNIT_SOURCE, 3);
    let names: Vec<String> = modules[0]
        .get_functions()
        .map(|function| function.get_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("sisu."))
        .collect();
    assert!(names.len() >= 4, "too few functions in {names:?}");
    for name in &names {
        let owners = definers(&modules, name);
        assert_eq!(owners.len(), 1, "`{name}` should have one body");
        for module in &modules {
            assert!(
                module.get_function(name).is_some(),
                "every unit should declare `{name}`"
            );
        }
    }
}

#[test]
fn split_units_should_export_a_function_only_when_another_unit_uses_it() {
    let context = Context::create();
    let modules = compiled_units(&context, UNIT_SOURCE, 3);
    let names: Vec<String> = modules[0]
        .get_functions()
        .map(|function| function.get_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("sisu."))
        .collect();
    let (mut exported, mut internal) = (0, 0);
    for name in &names {
        let [owner] = definers(&modules, name)[..] else {
            panic!("`{name}` should have one body");
        };
        let used_elsewhere = (0..modules.len()).any(|at| at != owner && uses(&modules[at], name));
        let pinned = UNIT_SOURCE_PINNED.contains(&name.as_str());
        let function = modules[owner].get_function(name).expect("the owner has it");
        if used_elsewhere || pinned {
            exported += 1;
            // Another unit links to it by name.
            assert_eq!(function.get_linkage(), Linkage::External, "`{name}`");
            assert_eq!(
                function.as_global_value().get_visibility(),
                GlobalVisibility::Hidden,
                "`{name}`"
            );
        } else {
            internal += 1;
            // No other unit refers to it, so it is internal, as in a build of one unit.
            assert_eq!(function.get_linkage(), Linkage::Internal, "`{name}`");
        }
        // The other units declare it as before.
        for (at, module) in modules.iter().enumerate().filter(|&(at, _)| at != owner) {
            let declared = module.get_function(name).expect("every unit declares it");
            assert_eq!(
                declared.get_linkage(),
                Linkage::External,
                "`{name}` in {at}"
            );
        }
    }
    assert!(
        exported > 0 && internal > 0,
        "{exported} exported, {internal} internal"
    );
}

#[test]
fn split_units_should_put_the_c_main_in_unit_0() {
    let context = Context::create();
    let modules = compiled_units(&context, UNIT_SOURCE, 3);
    assert_eq!(definers(&modules, "main"), [0]);
    assert!(
        modules[1..]
            .iter()
            .all(|m| m.get_function("main").is_none())
    );
}

#[test]
fn split_units_should_give_the_drop_depth_state_one_home() {
    let context = Context::create();
    let modules = compiled_units(&context, UNIT_SOURCE, 3);
    for (at, module) in modules.iter().enumerate() {
        for name in ["sisu_rc.depth", "sisu_rc.deferred"] {
            let global = module
                .get_global(name)
                .unwrap_or_else(|| panic!("unit {at} should have `{name}`"));
            assert_eq!(
                global.get_linkage(),
                Linkage::External,
                "unit {at} `{name}`"
            );
            assert_eq!(
                global.get_visibility(),
                GlobalVisibility::Hidden,
                "unit {at} `{name}`"
            );
            assert_eq!(
                global.get_initializer().is_some(),
                at == 0,
                "only unit 0 should give `{name}` an initializer, in unit {at}"
            );
        }
    }
}

#[test]
fn split_units_should_make_only_the_helpers_they_use() {
    let context = Context::create();
    let modules = compiled_units(&context, UNIT_SOURCE, 3);
    let owners = definers(&modules, "sisu.use_lone");
    assert_eq!(owners.len(), 1, "`use_lone` should have one body");
    assert_eq!(
        definers(&modules, "sisu_rc.release.Lone"),
        owners,
        "only the unit of `use_lone` should make the release helper of `Lone`"
    );
    assert_eq!(
        definers(&modules, "sisu_rc.release.Idle"),
        Vec::<usize>::new()
    );
}

#[test]
fn split_units_should_copy_each_any_table_they_use() {
    let context = Context::create();
    let modules = compiled_units(&context, UNIT_SOURCE, 3);
    let owners = definers(&modules, "sisu.main");
    assert_eq!(owners.len(), 1, "`main` should have one body");
    let table = "sisu.Circle:Shape";
    for (at, module) in modules.iter().enumerate() {
        let tables = global_names(module, "sisu.Circle:");
        if owners.contains(&at) {
            let global = module
                .get_global(table)
                .unwrap_or_else(|| panic!("unit {at} converts to `any`, so it needs {table}"));
            assert_eq!(global.get_linkage(), Linkage::Internal);
            assert!(global.is_constant());
        } else {
            assert!(
                tables.is_empty(),
                "unit {at} should have no table: {tables:?}"
            );
        }
    }
}

#[test]
fn split_units_should_define_inherited_tables() {
    let context = Context::create();
    let modules = compiled_units(&context, UNIT_SOURCE, 3);
    let owners = definers(&modules, "sisu.main");
    assert_eq!(owners.len(), 1, "`main` should have one body");
    let module = &modules[owners[0]];
    let mut names = global_names(module, "sisu.Circle:");
    names.sort();
    assert_eq!(
        names,
        [
            "sisu.Circle:Display",
            "sisu.Circle:Named",
            "sisu.Circle:Shape"
        ]
    );
    for name in &names {
        let global = module.get_global(name).expect("the table was listed");
        assert!(global.get_initializer().is_some(), "`{name}` needs slots");
        assert_eq!(global.get_linkage(), Linkage::Internal, "`{name}`");
    }
}

#[test]
fn one_unit_should_keep_every_function_internal() {
    let context = Context::create();
    let module = compiled(&context, UNIT_SOURCE);
    let names: Vec<String> = module
        .get_functions()
        .map(|function| function.get_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("sisu."))
        .collect();
    assert!(names.len() >= 4, "too few functions in {names:?}");
    for name in &names {
        let function = module.get_function(name).expect("the name was listed");
        assert_eq!(function.get_linkage(), Linkage::Internal, "`{name}`");
    }
}

/// At `-O2` with 2 units, the unit of `main` has a hidden body of `step` that LLVM may drop
/// after it inlines the call, and the unit of `step` has the function itself, external because
/// `main` calls it. `step` has two call sites, so it does not go to the unit of `main`.
#[test]
fn copy_should_be_available_externally() {
    let src = "fn step(i: i64) -> i64 { i * 3 + 1 }
fn main() {
    let mut sum = 0
    for i in 0..10 {
        sum += step(i) % 7 + step(0) % 1
    }
    print(sum)
}";
    let context = Context::create();
    let modules = compiled_units_at(&context, src, 2, OptLevel::O2);
    let [main_unit] = definers(&modules, "sisu.main")[..] else {
        panic!("`main` should have one body");
    };
    let copy = modules[main_unit]
        .get_function("sisu.step")
        .expect("the unit of `main` should have `step`");
    assert!(copy.count_basic_blocks() > 0, "the copy should have a body");
    assert_eq!(copy.get_linkage(), Linkage::AvailableExternally);
    assert_eq!(
        copy.as_global_value().get_visibility(),
        GlobalVisibility::Hidden
    );
    let home = &modules[1 - main_unit];
    let step = home
        .get_function("sisu.step")
        .expect("the other unit has `step`");
    assert_eq!(step.get_linkage(), Linkage::External);
}

/// Two statements join `out` and a parameter, each with a literal, so `page` has four `+`. At
/// `-O2` each `+` is one call of the join helper `@sisu_rc.concat.string`, which is `noinline`.
/// The three ways of a join stay out of `page`, so it holds no `phi` and no call of the
/// allocator. The result of a call ends the chain of `phi` nodes that LLVM walks (#633). The
/// argument of `page` is a literal, which `-O2` puts into `page`. An argument made at run time
/// lets jump threading copy one call, and leaves one `phi`.
#[test]
fn each_string_join_should_be_one_call_with_no_phi_at_o2() {
    const HELPER: &str = "@sisu_rc.concat.string";
    let context = Context::create();
    let module = optimized_after(
        &context,
        "fn page(t: string) -> string {\n    let mut out = \"\"\n    out = out + \"<p>\" + t\n    out = out + \"<li>\" + t\n    out\n}\n\nfn main() {\n    print(page(\"x\"))\n}",
        OptLevel::O2,
        |module| keep_functions(module, "page"),
    );
    let ir = module.print_to_string().to_string();
    let page = function_body(&ir, "@sisu.page(");
    let calls = page
        .lines()
        .filter(|l| l.contains("call ") && l.contains(&format!("{HELPER}(")))
        .count();
    assert_eq!(calls, 4, "calls of {HELPER} in\n{page}");
    assert!(!page.contains("phi "), "a `phi` in\n{page}");
    // The caller copies the bytes of `rhs`, so a literal gives a copy of a constant size. A copy
    // in the helper would leave `page` with no `memcpy`.
    let copies: Vec<&str> = (page.lines())
        .filter(|l| l.contains("call void @llvm.memcpy"))
        .collect();
    assert!(!copies.is_empty(), "no `memcpy` in\n{page}");
    for copy in copies {
        let length = copy.rsplit_once(", i64 ").map(|(_, rest)| rest);
        assert!(
            length.is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit())),
            "a `memcpy` of a length that is not constant: {copy}"
        );
    }
    for allocator in ["@sisu_alloc(", "@sisu_realloc("] {
        assert!(
            !page.contains(allocator),
            "a call of {allocator} in\n{page}"
        );
    }
    let mut headers = ir
        .lines()
        .filter(|l| l.starts_with("define ") && l.contains(&format!("{HELPER}(")));
    let header = headers
        .next()
        .unwrap_or_else(|| panic!("{HELPER} is not defined in\n{ir}"));
    assert!(
        headers.next().is_none(),
        "{HELPER} is defined twice in\n{ir}"
    );
    let (_, group) = header
        .trim_end_matches(" {")
        .rsplit_once(" #")
        .unwrap_or_else(|| panic!("{HELPER} has no attribute group in\n{ir}"));
    let attributes = ir
        .lines()
        .find(|l| l.starts_with(&format!("attributes #{group} =")))
        .unwrap_or_else(|| panic!("no attributes #{group} in\n{ir}"));
    assert!(attributes.contains("noinline"), "{HELPER}: {attributes}");
}

/// The length of the joined string is the sum of the two lengths, which the caller of the join
/// helper computes. So at `-O2` the index `a.len()` is in the bounds of `a + "!"`, and `at` holds
/// no bounds check. A length that is read from the result of the call would keep the check.
#[test]
fn the_length_of_a_string_join_should_reach_a_bounds_check_at_o2() {
    let context = Context::create();
    let module = optimized_after(
        &context,
        "fn at(a: string) -> u8 {\n    let b = (a + \"!\").bytes()\n    b[a.len()]\n}\n\nfn main(args: [string]) {\n    print(at(\"x{args.len()}\"))\n}",
        OptLevel::O2,
        |module| keep_functions(module, "at"),
    );
    let ir = module.print_to_string().to_string();
    let at = function_body(&ir, "@sisu.at(");
    assert!(
        !at.contains("@sisu_panic_bounds"),
        "a bounds check in\n{at}"
    );
}

/// The length of `a + b` folds with `a.len() + b.len()` at `-O2`, so `same` returns `true`.
#[test]
fn the_length_of_a_string_join_should_fold_in_a_compare_at_o2() {
    let context = Context::create();
    let module = optimized_at(
        &context,
        "fn same(a: string, b: string) -> bool {\n    let s = a + b\n    s.len() == a.len() + b.len()\n}\n\nfn main(args: [string]) {\n    print(same(\"x{args.len()}\", \"y{args.len()}\"))\n}",
        OptLevel::O2,
    );
    let ir = module.print_to_string().to_string();
    assert!(
        ir.contains("@sisu_print_bool(i1 zeroext true)"),
        "no constant `true` for `print_bool` in\n{ir}"
    );
}

/// `+=` on a field and on an element lower to the same join as `+`, so each is one call of the
/// join helper.
#[test]
fn a_string_append_to_a_field_or_an_element_should_call_the_join_helper() {
    let context = Context::create();
    let module = compiled(
        &context,
        "struct Holder {\n    s: string\n}\n\nfn f(mut h: Holder, xs: [string]) -> string {\n    let mut ys = xs\n    h.s += \"x\"\n    ys[0] += \"y\"\n    ys[0]\n}\n\nfn main() {\n    let mut h = Holder(s: \"a\")\n    print(f(mut h, [\"b\"]))\n    print(h.s)\n}",
    );
    let ir = module.print_to_string().to_string();
    let f = function_body(&ir, "@sisu.f(");
    let calls = f
        .lines()
        .filter(|l| l.contains("call ") && l.contains("@sisu_rc.concat.string("))
        .count();
    assert_eq!(calls, 2, "calls of the join helper in\n{f}");
}

/// GIVEN a call into `d` and a `goto` to a block that returns `d`
/// AND the same with a read of a field of `d`
/// WHEN `tail_return` looks for the statements that follow the call
/// THEN it finds the `return` of the whole local only: a field of the result is not the result.
/// No lowering returns a place with a projection, so the mir is by hand
#[test]
fn tail_return_should_not_take_a_read_of_a_projection_as_the_result() {
    let tail = |projections: Vec<Projection>| {
        let mut b = mir::tests::Builder::new("f");
        let d = b.local("d", Type::I64);
        b.block(
            vec![Statement::Assign {
                dest: Some(d),
                value: Rvalue::Call {
                    func: FuncId(0),
                    args: Vec::new(),
                    borrowed: Vec::new(),
                    span: Span::new(0, 0),
                    quiet: false,
                },
            }],
            Terminator::Goto(BlockId(1)),
        );
        b.block(
            vec![],
            Terminator::Return(Some(mir::Operand::Read(Place {
                local: d,
                projections,
                borrow: false,
                guard: false,
            }))),
        );
        let f = b.finish();
        tail_return(&f, &empty_goto_ends(&f), &f.blocks[0]).is_some()
    };
    assert!(
        tail(Vec::new()),
        "a read of the whole result should be the result"
    );
    let field = Projection::StructField { index: 0 };
    assert!(
        !tail(vec![field]),
        "a read of a field should not be the result"
    );
}

/// GIVEN a boxed struct chain of depth `n` written in `main`
/// WHEN codegen emits LLVM IR at `-O0` for `n` of 8, 16 and 32
/// THEN `sisu.main` calls `unique_box` `n` times and its IR lines grow linearly
#[test]
fn boxed_write_path_should_emit_linear_ir() {
    let measure = |n: usize| {
        let mut structs = String::new();
        for i in 0..n {
            use std::fmt::Write as _;
            writeln!(structs, "struct S{i} {{\n    p: S{}\n}}", i + 1)
                .expect("writing to a string should not fail");
        }
        writeln!(structs, "struct S{n} {{\n    _p: S0?\n    n: i64\n}}")
            .expect("writing to a string should not fail");
        let mut value = format!("S{n}(_p: None, n: 1)");
        for i in (0..n).rev() {
            value = format!("S{i}(p: {value})");
        }
        let path = ".p".repeat(n);
        let src = format!(
            "{structs}fn main() {{\n    let mut s = {value}\n    s{path}.n = 2\n    print(s{path}.n)\n}}"
        );
        let context = Context::create();
        let module = compiled(&context, &src);
        let ir = module.print_to_string().to_string();
        let main = function_body(&ir, "@sisu.main(");
        let calls = main
            .lines()
            .filter(|l| l.contains("call ") && l.contains("@sisu_rc.unique_box."))
            .count();
        assert_eq!(calls, n, "n = {n}");
        main.lines().count()
    };
    let _lines_8 = measure(8);
    let lines_16 = measure(16);
    let lines_32 = measure(32);
    assert!(
        lines_32 * 10 < lines_16 * 23,
        "IR lines grew superlinearly: 16 -> {lines_16}, 32 -> {lines_32}"
    );
}

#[test]
fn zero_and_one_case_switches_should_emit_branches_instead_of_llvm_switches() {
    let context = Context::create();
    // Covers 0- and 1-case dispatches in pattern matching, equality, release and show helpers.
    let src = "\
enum Light {
    Red
    Yellow
    Green
}

enum One {
    Only(i64)
}

enum Two {
    Empty
    Hold(string)
}

enum Tree {
    Leaf
    Node(Tree, Tree)
}

fn wait(l: Light) -> bool {
    match l {
        Light.Red => true
        _ => false
    }
}

fn digit(n: i64) -> i64 {
    match n {
        0 => 10
        1 => 20
        _ => 30
    }
}

fn main() {
    print(wait(Light.Red))
    print(digit(0))
    print(Light.Red == Light.Green)
    print(One.Only(1))
    print(Two.Empty)
    print(Two.Empty == Two.Hold(\"a\"))
    let mut two = Two.Hold(\"a\")
    two = Two.Empty
    print(two)
    print(Tree.Node(Tree.Leaf, Tree.Leaf))
    print(Tree.Leaf == Tree.Node(Tree.Leaf, Tree.Leaf))
}";
    let module = compiled(&context, src);
    let ir = module.print_to_string().to_string();

    let count = |name: &str, opcode: InstructionOpcode| -> usize {
        let function = module
            .get_function(name)
            .unwrap_or_else(|| panic!("the module should define `{name}` in\n{ir}"));
        instructions(function)
            .into_iter()
            .filter(|inst| inst.get_opcode() == opcode)
            .count()
    };

    let mut failures = Vec::new();
    for (name, min_icmp, min_cond_br, min_uncond_br) in [
        ("sisu.wait", 1, 1, 0),
        ("sisu.digit", 2, 2, 0),
        ("sisu_rc.eq.Light", 0, 0, 1),
        ("sisu_show.One", 0, 0, 1),
        ("sisu_show.Two", 1, 1, 0),
        ("sisu_rc.eq.Two", 1, 1, 0),
        ("sisu_rc.release.Two", 1, 1, 0),
        ("sisu_show_component.Tree", 1, 1, 2),
        ("sisu_rc.eq_component.Tree", 1, 1, 2),
    ] {
        let switches = count(name, InstructionOpcode::Switch);
        let icmps = count(name, InstructionOpcode::ICmp);
        let cond_brs = count(name, InstructionOpcode::CondBr);
        let uncond_brs = count(name, InstructionOpcode::UncondBr);
        if switches != 0 || icmps < min_icmp || cond_brs < min_cond_br || uncond_brs < min_uncond_br
        {
            failures.push(format!(
                "{name}: switches={switches}, icmp={icmps}, cond_br={cond_brs}, uncond_br={uncond_brs}"
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "0- and 1-case switches should emit branches, got:\n{}\n\n{ir}",
        failures.join("\n")
    );
}

#[test]
fn multi_case_switch_should_keep_an_llvm_switch_terminator() {
    let context = Context::create();
    // An `|` pattern and a three-variant enum `show` helper each need at least two switch cases.
    let src = "\
enum Light {
    Red
    Yellow
    Green
}

fn or_match(n: i64) -> i64 {
    match n {
        0 | 1 => 10
        _ => 20
    }
}

fn main() {
    print(or_match(0))
    print(Light.Red)
}";
    let module = compiled(&context, src);
    let ir = module.print_to_string().to_string();

    for name in ["sisu.or_match", "sisu_show.Light"] {
        let function = module
            .get_function(name)
            .unwrap_or_else(|| panic!("the module should define `{name}` in\n{ir}"));
        let switches = instructions(function)
            .into_iter()
            .filter(|inst| inst.get_opcode() == InstructionOpcode::Switch)
            .count();
        assert!(
            switches >= 1,
            "{name} should keep an LLVM switch terminator in\n{ir}"
        );
    }
}

/// Traces an `i64` IR value through `extractvalue`/`insertvalue` and `load i64, ptr %p` back to
/// the `getelementptr` instruction that produced `%p`.
fn trace_i64_gep<'a>(lines: &[&'a str], mut value: &'a str, context: &str) -> &'a str {
    while let Some(text) = defined_by(lines, value).filter(|t| t.starts_with("extractvalue ")) {
        let [agg, index] = after_type(text)[..] else {
            panic!("{context}: unexpected `{text}`");
        };
        value = element(lines, agg, index);
    }
    let load = defined_by(lines, value)
        .unwrap_or_else(|| panic!("{context}: missing definition for `{value}`"));
    let ptr = load
        .strip_prefix("load i64, ptr ")
        .and_then(|rest| rest.split(',').next())
        .unwrap_or_else(|| {
            panic!("{context}: expected `load i64, ptr ...` for `{value}`, got `{load}`")
        });
    let gep = defined_by(lines, ptr)
        .unwrap_or_else(|| panic!("{context}: missing definition for `{ptr}`"));
    assert!(
        gep.starts_with("getelementptr "),
        "{context}: expected `getelementptr` for `{ptr}`, got `{gep}`"
    );
    gep
}

/// Checks each `alone` block in `main` for a branch to `ends` or `copy` on `icmp eq i64`.
/// The comparison must pair the array value's word 2 with `header.len`.
fn assert_alone_compares_array_and_header_lens(main: &str, label: &str) {
    let main_lines: Vec<&str> = main.lines().map(str::trim).collect();
    let alone_blocks: Vec<_> = blocks(main)
        .into_iter()
        .filter(|(name, _)| name.starts_with("alone"))
        .collect();
    assert!(
        !alone_blocks.is_empty(),
        "{label}: missing `alone` block in\n{main}"
    );
    for (name, lines) in alone_blocks {
        assert!(
            !lines.iter().any(|l| l.contains("icmp eq ptr ")),
            "{label} ({name}): unexpected `icmp eq ptr` in\n{}",
            lines.join("\n")
        );
        let branch = lines
            .iter()
            .find(|l| l.starts_with("br i1 "))
            .unwrap_or_else(|| {
                panic!("{label} ({name}): missing `br i1` in\n{}", lines.join("\n"))
            });
        let targets = successors_of(branch);
        assert!(
            targets.len() == 2 && targets[0].starts_with("ends") && targets[1].starts_with("copy"),
            "{label} ({name}): expected branch to `ends` and `copy`, got `{branch}`"
        );
        let cond = branch
            .strip_prefix("br i1 ")
            .and_then(|rest| rest.split(',').next())
            .unwrap_or_else(|| panic!("{label} ({name}): malformed branch `{branch}`"));
        let icmp = defined_by(&lines, cond).unwrap_or_else(|| {
            panic!(
                "{label} ({name}): missing definition of `{cond}` in\n{}",
                lines.join("\n")
            )
        });
        let (lhs, rhs) = icmp
            .strip_prefix("icmp eq i64 ")
            .and_then(|rest| rest.split_once(", "))
            .unwrap_or_else(|| {
                panic!("{label} ({name}): expected `icmp eq i64` for `{cond}`, got `{icmp}`")
            });
        let geps = [
            trace_i64_gep(&main_lines, lhs, &format!("{label} ({name}) lhs")),
            trace_i64_gep(&main_lines, rhs, &format!("{label} ({name}) rhs")),
        ];
        assert!(
            geps.iter().any(|g| {
                g.starts_with("getelementptr inbounds nuw { ptr, ptr, i64 }, ptr ")
                    && g.ends_with(", i32 0, i32 2")
            }),
            "{label} ({name}): expected array value word 2 GEP among {geps:?}"
        );
        assert!(
            geps.iter().any(|g| {
                g.starts_with("getelementptr inbounds nuw { i64, i64, i64 }, ptr ")
                    && g.ends_with(", i32 0, i32 1")
            }),
            "{label} ({name}): expected array header field 1 (`len`) GEP among {geps:?}"
        );
    }
}

#[test]
fn zero_sized_array_push_should_compare_lengths_and_never_store_negative_header_len() {
    let context = Context::create();
    // Max-length slices must copy instead of overflowing `header.len` in `resize`.
    let red_cases = [
        (
            "empty struct slice",
            "struct E {}\nfn make() -> [E] {\n    let a = [E(); 9223372036854775807]\n    a[0..1]\n}\nfn main() {\n    let mut s = make()\n    s.push(E())\n    s.push(E())\n    print(s.len())\n}\n",
        ),
        (
            "unit slice",
            "fn noop() {}\nfn make() -> [unit] {\n    let a = [noop(); 9223372036854775807]\n    a[0..1]\n}\nfn main() {\n    let mut s = make()\n    s.push(noop())\n    s.push(noop())\n    print(s.len())\n}\n",
        ),
    ];
    for (label, src) in red_cases {
        let raw = compiled(&context, src).print_to_string().to_string();
        let main = function_body(&raw, "@sisu.main(");
        assert_alone_compares_array_and_header_lens(main, label);
        let o2 = optimized_at(&context, src, OptLevel::O2)
            .print_to_string()
            .to_string();
        assert!(
            !o2.contains("store i64 -"),
            "{label}: unexpected negative header store in -O2 IR\n{o2}"
        );
    }

    // Regression guard: non-zero-sized element slices keep pointer comparison, unchanged.
    let sized_src = "\
fn make() -> [i64] {
    let a = [1; 10]
    a[0..1]
}
fn main() {
    let mut s = make()
    s.push(2)
    print(s.len())
}
";
    let sized_raw = compiled(&context, sized_src).print_to_string().to_string();
    let sized_main = function_body(&sized_raw, "@sisu.main(");
    let sized_blocks = blocks(sized_main);
    let sized_alone = block_lines(&sized_blocks, "alone");
    assert!(
        sized_alone.iter().any(|l| l.contains("icmp eq ptr ")),
        "[i64] slice push (unchanged): expected `icmp eq ptr` in\n{}",
        sized_alone.join("\n")
    );
}

/// Builds `S0..S16` (4-ary zero-sized struct tree), `Mixed`, `M0`, `NeverEq`, and `Wrap`.
fn nested_zero_sized_struct_program() -> String {
    use std::fmt::Write as _;

    let mut src = String::from("struct S0 { a: unit; b: unit; c: unit; d: unit }\n");
    for level in 1..=16 {
        let prev = level - 1;
        writeln!(
            src,
            "struct S{level} {{ a: S{prev}; b: S{prev}; c: S{prev}; d: S{prev} }}"
        )
        .expect("writing to a string should not fail");
    }
    src.push_str(
        "\
struct Mixed {
    first: i64
    empty: S16
    second: i64
}
struct M0 {
    x: u8
",
    );
    for index in 0..40 {
        writeln!(src, "    u{index}: unit").expect("writing to a string should not fail");
    }
    src.push_str(
        "\
}
struct NeverEq: Eq {
    fn eq(self, _other: Self) -> bool { false }
}
struct Wrap {
    inner: NeverEq
}
fn f(x: S16?) -> bool { x == None }
fn same(a: S16, b: S16) -> bool { a == b }
fn build16() -> S16 {
    let s0 = S0(a: {}, b: {}, c: {}, d: {})
",
    );
    for level in 1..=16 {
        let prev = level - 1;
        writeln!(
            src,
            "    let s{level} = S{level}(a: s{prev}, b: s{prev}, c: s{prev}, d: s{prev})"
        )
        .expect("writing to a string should not fail");
    }
    src.push_str(
        "\
    s16
}
fn main() {
    let s = build16()
    let m = Mixed(first: 1, empty: s, second: 2)
    let m0 = M0(x: 1",
    );
    for index in 0..40 {
        write!(src, ", u{index}: {{}}").expect("writing to a string should not fail");
    }
    src.push_str(
        "\
)
    print(f(Some(s)))
    print(same(s, s))
    print(m.first + m.second)
    print(m0.x)
    print(NeverEq() == NeverEq())
    print(Wrap(inner: NeverEq()) == Wrap(inner: NeverEq()))
}
",
    );
    src
}

#[test]
fn zero_sized_struct_fields_should_be_omitted_from_llvm_struct_bodies() {
    let context = Context::create();
    let src = nested_zero_sized_struct_program();

    let raw = compiled(&context, &src);
    for level in 0..=16 {
        let name = format!("sisu.S{level}");
        let ty = raw
            .get_struct_type(&name)
            .unwrap_or_else(|| panic!("missing struct type `{name}`"));
        assert_eq!(
            ty.count_fields(),
            0,
            "`{name}` should have 0 LLVM fields, got {}",
            ty.count_fields()
        );
    }
    let mixed = raw
        .get_struct_type("sisu.Mixed")
        .expect("missing struct type `sisu.Mixed`");
    assert_eq!(mixed.count_fields(), 2, "`sisu.Mixed` should drop `empty`");
    let i64_ty: BasicTypeEnum<'_> = context.i64_type().into();
    assert_eq!(mixed.get_field_types(), vec![i64_ty, i64_ty]);

    let m0 = raw
        .get_struct_type("sisu.M0")
        .expect("missing struct type `sisu.M0`");
    assert_eq!(m0.count_fields(), 1, "`sisu.M0` should keep only `i8`");
    let i8_ty: BasicTypeEnum<'_> = context.i8_type().into();
    assert_eq!(m0.get_field_types(), vec![i8_ty]);

    assert!(
        raw.get_function("sisu_rc.eq.S16").is_none(),
        "reflexive zero-sized struct `S16` should not emit `@sisu_rc.eq.S16`"
    );
    assert!(
        raw.get_function("sisu_rc.eq.NeverEq").is_some(),
        "`NeverEq` with written `Eq` should declare `@sisu_rc.eq.NeverEq`"
    );
    assert!(
        raw.get_function("sisu_rc.eq.Wrap").is_some(),
        "`Wrap` holding written `Eq` should declare `@sisu_rc.eq.Wrap`"
    );

    for level in [OptLevel::O0, OptLevel::O2] {
        let machine = target_machine(level).expect("the host is a target");
        let module = optimized_at(&context, &src, level);
        object_code(&module, &machine).expect("object codegen should finish cleanly");
    }
}

#[test]
fn zero_sized_array_fill_and_equality_should_emit_no_element_loop() {
    let context = Context::create();
    let unit_fill = "fn noop() {}\nfn main() {\n    let a = [noop(); 9223372036854775807]\n    print(a.len())\n}\n";
    let struct_fill =
        "struct E {}\nfn main() {\n    let a = [E(); 9223372036854775807]\n    print(a.len())\n}\n";
    for (label, src, helper) in [
        (
            "unit fill",
            unit_fill,
            "define internal { ptr, ptr, i64 } @\"sisu_rc.fill.[unit]\"(",
        ),
        (
            "struct fill",
            struct_fill,
            "define internal { ptr, ptr, i64 } @\"sisu_rc.fill.[E]\"(",
        ),
    ] {
        let ir = compiled(&context, src).print_to_string().to_string();
        let main = function_body(&ir, "@sisu.main(");
        assert!(
            !main.contains("array.head:"),
            "{label}: unexpected `array.head:` loop in\n{main}"
        );
        let fill = function_body(&ir, helper);
        assert!(
            !fill.contains("array.head:"),
            "{label}: unexpected `array.head:` loop in\n{fill}"
        );
    }

    let unit_eq = "fn noop() {}\nfn main(args: [string]) {\n    let n = args.len()\n    let m = n + 1\n    print([noop(); n] == [noop(); m])\n}\n";
    let struct_eq = "struct E {}\nfn main(args: [string]) {\n    let n = args.len()\n    let m = n + 1\n    print([E(); n] == [E(); m])\n}\n";
    for (label, src, helper) in [
        (
            "unit array eq",
            unit_eq,
            "define internal i1 @\"sisu_rc.eq.[unit]\"(",
        ),
        (
            "struct array eq",
            struct_eq,
            "define internal i1 @\"sisu_rc.eq.[E]\"(",
        ),
    ] {
        let ir = compiled(&context, src).print_to_string().to_string();
        let body = function_body(&ir, helper);
        assert!(
            !body.contains("array.head:"),
            "{label}: unexpected `array.head:` loop in\n{body}"
        );
    }

    // Regression guards: sized elements and unreflexive zero-sized structs keep loops, unchanged.
    let sized_fill = "fn main() {\n    let a = [1; 10]\n    print(a.len())\n}\n";
    let sized_ir = compiled(&context, sized_fill).print_to_string().to_string();
    let sized_fill_body = function_body(
        &sized_ir,
        "define internal { ptr, ptr, i64 } @\"sisu_rc.fill.[i64]\"(",
    );
    assert!(
        sized_fill_body.contains("array.head:"),
        "[1; 10] (unchanged): expected `array.head:` loop in\n{sized_fill_body}"
    );

    let written_eq = "\
struct NeverEq: Eq {
    fn eq(self, _other: Self) -> bool { false }
}
struct Wrap {
    inner: NeverEq
}
fn main() {
    print([NeverEq(); 2] == [NeverEq(); 2])
    print([Wrap(inner: NeverEq()); 2] == [Wrap(inner: NeverEq()); 2])
}
";
    let written_ir = compiled(&context, written_eq).print_to_string().to_string();
    for helper in [
        "define internal i1 @\"sisu_rc.eq.[NeverEq]\"(",
        "define internal i1 @\"sisu_rc.eq.[Wrap]\"(",
    ] {
        let body = function_body(&written_ir, helper);
        assert!(
            body.contains("array.head:"),
            "{helper} (unchanged): expected `array.head:` loop in\n{body}"
        );
    }
}

#[test]
fn zero_sized_array_trim_should_skip_helper_and_optional_branches() {
    let context = Context::create();
    let zero_src = "\
struct E {}
struct BoxE {
    xs: [E]
    oxs: [E]?
    doxs: [E]??
}
struct BoxUnit {
    xs: [unit]
    oxs: [unit]?
}
fn store_zero(a: [E], oa: [E]?, doa: [E]??, u: [unit], ou: [unit]?) {
    let arr_e: [[E]] = [a]
    let arr_oe: [[E]?] = [oa]
    let arr_doe: [[E]??] = [doa]
    let arr_u: [[unit]] = [u]
    let arr_ou: [[unit]?] = [ou]
    let be = BoxE(xs: a, oxs: oa, doxs: doa)
    let bu = BoxUnit(xs: u, oxs: ou)
    print(arr_e.len() + arr_oe.len() + arr_doe.len() + arr_u.len() + arr_ou.len())
    print(be.xs.len() + (be.oxs?.len() ?? 0) + ((be.doxs ?? None)?.len() ?? 0))
    print(bu.xs.len() + (bu.oxs?.len() ?? 0))
}
fn main() {
    store_zero([E()], Some([E()]), Some(Some([E()])), [{}], Some([{}]))
}
";
    let zero_ir = compiled(&context, zero_src).print_to_string().to_string();
    assert!(
        !zero_ir.contains("sisu_rc.trim."),
        "zero-sized array trim should not declare `sisu_rc.trim.` in\n{zero_ir}"
    );
    for label in ["trim.some:", "trim.whole:", "trim.call:"] {
        assert!(
            !zero_ir.contains(label),
            "zero-sized array trim should not emit `{label}` in\n{zero_ir}"
        );
    }

    // Regression guard: non-zero-sized element arrays keep trim helper and branches, unchanged.
    let sized_src = "\
fn store_sized(xs: [i64], oxs: [i64]?) {
    let arr: [[i64]] = [xs]
    let oarr: [[i64]?] = [oxs]
    print(arr.len() + oarr.len())
}
fn main() {
    store_sized([1, 2], Some([3]))
}
";
    let sized_ir = compiled(&context, sized_src).print_to_string().to_string();
    assert!(
        sized_ir.contains("@\"sisu_rc.trim.[i64]\"("),
        "[i64] trim (unchanged): expected `@\"sisu_rc.trim.[i64]\"` in\n{sized_ir}"
    );
    for label in ["trim.some:", "trim.whole:", "trim.call:"] {
        assert!(
            sized_ir.contains(label),
            "[i64] trim (unchanged): expected `{label}` in\n{sized_ir}"
        );
    }
}

/// The first `i64` SSA operand of an instruction `<op> i64 <val>, ...`.
fn i64_operand(text: &str) -> Option<&str> {
    text.split_once(" i64 ")?.1.split(", ").next()
}

/// Finds `br i1 <cond>, label %<true_lbl>, label %<false_lbl>` in `lines`.
fn cond_branch<'a>(lines: &[&'a str], cond: &str) -> Option<(usize, &'a str, &'a str)> {
    let prefix = format!("br i1 {cond}, ");
    let index = lines.iter().position(|line| line.starts_with(&prefix))?;
    let [true_lbl, false_lbl] = branch_targets(&lines[index..=index], cond);
    Some((index, true_lbl, false_lbl))
}

/// The label of the basic block that contains line `index` in `body`.
fn block_of(body: &str, index: usize) -> Option<&str> {
    body.lines()
        .take(index)
        .filter_map(|line| {
            if line.starts_with(' ') || line.is_empty() {
                return None;
            }
            let (label, _) = line.split_once(':')?;
            (!label.contains(' ')).then_some(label)
        })
        .last()
}

/// Asserts that `cmp` at `cmp_at` branches to `skip_label` when true and to `"heap"` when false,
/// and that `next_at` sits in `"heap"` after the branch.
fn assert_static_branch(
    body: &str,
    lines: &[&str],
    cmp_at: usize,
    cmp: &str,
    skip_label: &str,
    next_at: usize,
) {
    let (br_at, true_lbl, false_lbl) =
        cond_branch(lines, cmp).unwrap_or_else(|| panic!("no branch on {cmp} in\n{body}"));
    assert_eq!(
        true_lbl, skip_label,
        "static branch should skip to {skip_label} on true in\n{body}"
    );
    assert_eq!(
        false_lbl, "heap",
        "static branch should continue to heap on false in\n{body}"
    );
    assert!(
        cmp_at < br_at && br_at < next_at,
        "static check and branch should precede heap step in\n{body}"
    );
    assert_eq!(
        block_of(body, next_at),
        Some("heap"),
        "heap step should live in the heap block in\n{body}"
    );
}

/// Asserts that `@sisu_rc.trim.string` guards its block count with `cmp_prefix` and `cmp_suffix`
/// and branches to `keep` on true and `heap` (containing the `cap` load) on false.
fn assert_string_trim_static_guard(ir: &str, cmp_prefix: &str, cmp_suffix: &str) {
    let body = function_body(
        ir,
        "define internal { ptr, ptr, i64 } @sisu_rc.trim.string(",
    );
    let lines: Vec<&str> = body.lines().map(str::trim).collect();
    let (_, cap_ptr, cap_gep) = instruction(&lines, &|t| {
        t.starts_with("getelementptr ") && t.ends_with(", i32 0, i32 2")
    })
    .unwrap_or_else(|| panic!("no cap GEP in trim.string\n{body}"));
    let block = cap_gep
        .split_once(", ptr ")
        .and_then(|(_, rest)| rest.split(", ").next())
        .unwrap_or_else(|| panic!("no base block in {cap_gep:?}\n{body}"));
    let cap_load_prefix = format!("load i64, ptr {cap_ptr}");
    let (cap_at, _, _) = instruction(&lines, &|t| t.starts_with(cap_load_prefix.as_str()))
        .unwrap_or_else(|| panic!("no cap load in trim.string\n{body}"));
    let (check_at, cmp, _) = instruction(&lines, &|t| {
        t.starts_with(cmp_prefix)
            && t.ends_with(cmp_suffix)
            && count_owner(&lines, t) == Some(block)
    })
    .unwrap_or_else(|| panic!("no static count check on {block} in trim.string\n{body}"));
    assert_static_branch(body, &lines, check_at, cmp, "keep", cap_at);
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "checks retain, release, fill, and trim isolation on one compiled program"
)]
fn string_rc_helpers_should_isolate_static_checks_from_other_types() {
    let context = Context::create();
    // Retain and release a boxed struct, `[i64]`, and dynamic string, plus fills and string trim.
    let src = "\
struct Node {
    next: Node?
}
struct Holder {
    text: string
}
fn fill(s: string, n: i64) -> [string] {
    [s; n]
}
fn fill_ints(xs: [i64], n: i64) -> [[i64]] {
    [xs; n]
}
fn main() {
    let node = Node(next: Some(Node(next: None)))
    let copy_node = node
    let xs = [1, 2]
    let ys = xs
    let int_rows = fill_ints(xs, 2)
    let s = \"a\" + \"b\"
    let t = s
    let held = Holder(text: s[..1])
    let filled = fill(s, 2)
    print(xs.len() + ys.len() + int_rows.len() + filled.len())
    print(t)
    print(held.text)
    print(node.next != None && copy_node.next != None)
}
";
    let ir = compiled(&context, src).print_to_string().to_string();
    for header in [
        "define internal void @sisu_rc.retain(ptr",
        "define internal void @\"sisu_rc.release.[i64]\"(ptr",
    ] {
        let body = function_body(&ir, header);
        assert!(
            !body.contains("icmp slt i64"),
            "{header} should not check for negative counts in\n{body}"
        );
        assert!(
            !body.contains("-9223372036854775808"),
            "{header} should not check for the static sentinel in\n{body}"
        );
    }

    let fill_ints = function_body(
        &ir,
        "define internal { ptr, ptr, i64 } @\"sisu_rc.fill.[[i64]]\"(",
    );
    let (share, _) = fill_ints
        .split_once("fill.share:")
        .and_then(|(_, rest)| rest.split_once("fill.done:"))
        .unwrap_or_else(|| panic!("no fill.share block in\n{fill_ints}"));
    assert!(
        !share.contains("icmp slt i64"),
        "non-string fill.share should not check for negative counts in\n{fill_ints}"
    );
    assert!(
        !share.contains("-9223372036854775808"),
        "non-string fill.share should not check for the static sentinel in\n{fill_ints}"
    );
    assert!(
        !share.contains("heap:"),
        "non-string fill.share should not branch on a static string in\n{fill_ints}"
    );

    for (header, skip_label, suffix) in [
        (
            "define internal void @sisu_rc.retain.string(ptr",
            "done",
            Some(", 1"),
        ),
        (
            "define internal void @sisu_rc.release.string(ptr",
            "done",
            Some(", -1"),
        ),
        (
            "define internal { ptr, ptr, i64 } @\"sisu_rc.fill.[string]\"(",
            "fill.done",
            None,
        ),
    ] {
        let step = |t: &str| t.starts_with("add i64 ") && suffix.is_none_or(|end| t.ends_with(end));
        let body = function_body(&ir, header);
        let lines: Vec<&str> = body.lines().map(str::trim).collect();
        let (add_at, _, add_text) = instruction(&lines, &step)
            .unwrap_or_else(|| panic!("no count add in {header}\n{body}"));
        let count_val = i64_operand(add_text)
            .unwrap_or_else(|| panic!("{add_text:?} should have an i64 operand in\n{body}"));
        assert!(
            count_owner(&lines, add_text).is_some(),
            "{add_text:?} should use a loaded count in\n{body}"
        );
        let (slt_at, cmp, _) = instruction(&lines, &|t| {
            t.starts_with("icmp slt i64 ")
                && t.ends_with(", 0")
                && i64_operand(t) == Some(count_val)
        })
        .unwrap_or_else(|| {
            panic!("no static sign check reusing loaded count {count_val} in {header}\n{body}")
        });
        assert_static_branch(body, &lines, slt_at, cmp, skip_label, add_at);
    }

    assert_string_trim_static_guard(&ir, "icmp slt i64 ", ", 0");
}

#[test]
fn rc_checks_should_guard_string_retain_release_and_fill_after_static_check() {
    let context = Context::create();
    let src = "\
struct Holder {
    text: string
}
fn fill(s: string, n: i64) -> [string] {
    [s; n]
}
fn main() {
    let s = \"a\" + \"b\"
    let t = s
    let held = Holder(text: s[..1])
    let filled = fill(s, 2)
    print(filled.len())
    print(t)
    print(held.text)
}
";
    let ir = compiled_with(&context, src, true)
        .print_to_string()
        .to_string();
    for (header, skip_label, kind, suffix) in [
        (
            "define internal void @sisu_rc.retain.string(ptr",
            "done",
            0,
            Some(", 1"),
        ),
        (
            "define internal void @sisu_rc.release.string(ptr",
            "done",
            1,
            Some(", -1"),
        ),
        (
            "define internal { ptr, ptr, i64 } @\"sisu_rc.fill.[string]\"(",
            "fill.done",
            0,
            None,
        ),
    ] {
        let step = |t: &str| t.starts_with("add i64 ") && suffix.is_none_or(|end| t.ends_with(end));
        let body = function_body(&ir, header);
        assert_count_checked(body, kind, &step);
        let lines: Vec<&str> = body.lines().map(str::trim).collect();
        let (_, _, step_text) = instruction(&lines, &step)
            .unwrap_or_else(|| panic!("no count step in {header}\n{body}"));
        let count_val = i64_operand(step_text)
            .unwrap_or_else(|| panic!("{step_text:?} should have an i64 operand in\n{body}"));
        assert!(
            count_owner(&lines, step_text).is_some(),
            "{step_text:?} should use a loaded count in\n{body}"
        );
        let (eq_at, cmp, _) = instruction(&lines, &|t| {
            t.starts_with("icmp eq i64 ")
                && t.ends_with(", -9223372036854775808")
                && i64_operand(t) == Some(count_val)
        })
        .unwrap_or_else(|| {
            panic!("no static sentinel check reusing loaded count {count_val} in {header}\n{body}")
        });
        let (slt_at, _, _) = instruction(&lines, &|t| {
            t.starts_with("icmp slt i64 ")
                && t.ends_with(", 1")
                && i64_operand(t) == Some(count_val)
        })
        .unwrap_or_else(|| {
            panic!("no RC fault check reusing loaded count {count_val} in {header}\n{body}")
        });
        assert_static_branch(body, &lines, eq_at, cmp, skip_label, slt_at);
    }

    assert_string_trim_static_guard(&ir, "icmp eq i64 ", ", -9223372036854775808");
}

#[test]
fn string_literals_should_emit_deduplicated_static_rodata_globals() {
    let context = Context::create();
    // Moving `a`, `b`, and `c` into the array forces `Rvalue::CopyStr` for each literal.
    let src = "\
fn words() -> [string] {
    let a = \"hello\"
    let b = \"hello\"
    let c = \"world\"
    [a, b, c]
}
fn main() { print(words().len()) }
";
    let ir = compiled(&context, src).print_to_string().to_string();
    let globals: Vec<&str> = ir.lines().filter(|line| line.starts_with("@str")).collect();
    let hello: Vec<&&str> = globals
        .iter()
        .filter(|line| line.contains(r#"c"hello""#))
        .collect();
    assert_eq!(hello.len(), 1, "expected one global for \"hello\" in\n{ir}");
    assert!(
        hello[0].contains(
            r#"private unnamed_addr constant { i64, i64, i64, [5 x i8] } { i64 -9223372036854775808, i64 5, i64 5, [5 x i8] c"hello" }"#,
        ),
        "unexpected global for \"hello\": {}",
        hello[0]
    );
    let world: Vec<&&str> = globals
        .iter()
        .filter(|line| line.contains(r#"c"world""#))
        .collect();
    assert_eq!(world.len(), 1, "expected one global for \"world\" in\n{ir}");
    assert!(
        world[0].contains("private unnamed_addr constant")
            && world[0].contains("i64 -9223372036854775808"),
        "unexpected global for \"world\": {}",
        world[0]
    );

    let words = function_body(&ir, "@sisu.words(");
    assert!(
        !words.contains("@sisu_rc.retain"),
        "@sisu.words should not retain static string literals:\n{words}"
    );
}

/// Dropping a string literal at `-O2` folds the read-only count check away and emits no load or
/// `@sisu_free`. When two distinct literals merge in a `select` before drop, LLVM 23
/// `InstCombine`'s `hasOneUse` limit still leaves a load and a dead `@sisu_free`.
#[test]
fn dropping_a_string_literal_should_elide_load_and_free_at_o2() {
    let context = Context::create();
    // `k` keeps `@sisu.pick` alive while `-O2` folds the static count of each branch literal.
    let src = "\
fn pick(k: i64) -> i64 {
    let s = \"constant\"
    let n = if k > 0 {
        let t = s
        t.len()
    } else {
        let u = \"other\"
        u.len()
    }
    n + k
}
fn main() { print(pick((read_line() ?? \"\").len())) }
";
    let module = optimized_after(&context, src, OptLevel::O2, |module| {
        keep_functions(module, "pick");
    });
    let ir = module.print_to_string().to_string();
    let pick = function_body(&ir, "@sisu.pick(");
    assert!(
        !pick.contains("@sisu_rc."),
        "@sisu.pick should not call any RC helper at -O2:\n{pick}"
    );
    assert!(
        !pick.contains("@sisu_free"),
        "@sisu.pick should not call @sisu_free at -O2:\n{pick}"
    );
    assert!(
        !pick.contains("load i64"),
        "@sisu.pick should not load any i64 count at -O2:\n{pick}"
    );
}

fn assert_noinline_fill_calls(ir: &str, caller: &str, symbol: &str, expected_calls: usize) {
    let helper_ref = format!("@\"{symbol}\"");
    let calls = caller
        .lines()
        .filter(|line| line.contains("call ") && line.contains(&format!("{helper_ref}(")))
        .count();
    assert_eq!(calls, expected_calls, "calls of {helper_ref} in\n{caller}");
    let mut headers = ir
        .lines()
        .filter(|line| line.starts_with("define ") && line.contains(&format!("{helper_ref}(")));
    let header = headers
        .next()
        .unwrap_or_else(|| panic!("{helper_ref} is not defined in\n{ir}"));
    assert!(
        headers.next().is_none(),
        "{helper_ref} is defined twice in\n{ir}"
    );
    let (_, group) = header
        .trim_end_matches(" {")
        .rsplit_once(" #")
        .unwrap_or_else(|| panic!("{helper_ref} has no attribute group in\n{ir}"));
    let attributes = ir
        .lines()
        .find(|line| line.starts_with(&format!("attributes #{group} =")))
        .unwrap_or_else(|| panic!("no attributes #{group} in\n{ir}"));
    assert!(
        attributes.contains("noinline"),
        "{helper_ref}: {attributes}"
    );
}

/// The fill helper of a counted array carries `noinline`, so `-O2` keeps its loop out of functions
/// with several fills. Array drops omit `noinline`.
#[test]
fn counted_array_fill_should_stay_noinline_at_o2() {
    let context = Context::create();
    // Runtime `n` keeps each fill live while literals skip `trim` so jump threading keeps exact
    // call counts.
    let src = "\
fn fills(n: i64) -> i64 {
    let a = [\"a\"; n]
    let b = [\"b\"; n]
    let c = [\"c\"; n]
    a.len() + b.len() + c.len()
}
fn main(args: [string]) {
    print(fills(args.len() + 2))
}
";
    let noinline = Attribute::get_named_enum_kind_id("noinline");
    let module = optimized_after(&context, src, OptLevel::O2, |module| {
        keep_functions(module, "fills");
        for (symbol, expected) in [
            ("sisu_rc.fill.[string]", true),
            ("sisu_rc.drop.[string]", false),
        ] {
            let function = module
                .get_function(symbol)
                .unwrap_or_else(|| panic!("{symbol} is not in the module"));
            assert_eq!(
                function
                    .get_enum_attribute(AttributeLoc::Function, noinline)
                    .is_some(),
                expected,
                "noinline on {symbol}"
            );
        }
    });
    let ir = module.print_to_string().to_string();
    let fills = function_body(&ir, "@sisu.fills(");
    assert_noinline_fill_calls(&ir, fills, "sisu_rc.fill.[string]", 3);
}

/// Uncounted array fills call `noinline` `@sisu_rc.fill.[T]` helpers at `-O2`, so repeated fills
/// stay linear. Zero-sized fills omit element loops, and `bool` fills lower to `memset`.
#[test]
fn uncounted_array_fill_should_stay_noinline_at_o2() {
    use std::fmt::Write;

    let context = Context::create();
    // 40 `i64` fields (320 bytes > 256 bytes) keep `Wide` in memory across calls.
    let (mut wide_fields, mut wide_init) = (String::new(), String::new());
    for i in 0..40 {
        let _ = writeln!(wide_fields, "    f{i}: i64");
        let _ = write!(wide_init, "{}f{i}: {i}", if i > 0 { ", " } else { "" });
    }
    let src = format!(
        "struct E {{}}\nstruct Wide {{\n{wide_fields}}}\n\
         fn fills(n: i64, b: bool, w: Wide) -> i64 {{\n\
             let a = [1; n]\n    let a2 = [2; n]\n\
             let bs = [true; n]\n    let bs2 = [b; n]\n\
             let es = [E(); n]\n    let ws = [w; n]\n\
             a.len() + a2.len() + bs.len() + bs2.len() + es.len() + ws.len()\n\
         }}\n\
         fn main(args: [string]) {{\n\
             let n = args.len() + 2\n\
             print(fills(n, n > 2, Wide({wide_init})))\n\
         }}\n"
    );
    let helpers = [
        ("sisu_rc.fill.[i64]", 2),
        ("sisu_rc.fill.[bool]", 2),
        ("sisu_rc.fill.[E]", 1),
        ("sisu_rc.fill.[Wide]", 1),
    ];
    let noinline = Attribute::get_named_enum_kind_id("noinline");
    let module = optimized_after(&context, &src, OptLevel::O2, |module| {
        keep_functions(module, "fills");
        for (symbol, _) in helpers {
            let function = module
                .get_function(symbol)
                .unwrap_or_else(|| panic!("{symbol} is not in the module"));
            assert!(
                function
                    .get_enum_attribute(AttributeLoc::Function, noinline)
                    .is_some(),
                "{symbol} should carry `noinline`"
            );
        }
        let drop_i64 = module
            .get_function("sisu_rc.drop.[i64]")
            .expect("sisu_rc.drop.[i64] should be in the module");
        assert!(
            drop_i64
                .get_enum_attribute(AttributeLoc::Function, noinline)
                .is_none(),
            "noinline on sisu_rc.drop.[i64]"
        );
    });
    let ir = module.print_to_string().to_string();
    let fills = function_body(&ir, "@sisu.fills(");
    assert!(!fills.contains("array.head:"), "inline fill loop:\n{fills}");
    for (symbol, expected_calls) in helpers {
        assert_noinline_fill_calls(&ir, fills, symbol, expected_calls);
    }
    let def_body = |symbol: &str| {
        let header = ir
            .lines()
            .find(|line| line.starts_with("define ") && line.contains(&format!("@\"{symbol}\"(")))
            .unwrap_or_else(|| panic!("no @\"{symbol}\" definition in\n{ir}"));
        function_body(&ir, header)
    };
    let zero_fill = def_body("sisu_rc.fill.[E]");
    assert!(!zero_fill.contains("array.head:"), "loop in\n{zero_fill}");
    let bool_fill = def_body("sisu_rc.fill.[bool]");
    assert!(
        bool_fill.contains("@llvm.memset"),
        "no memset:\n{bool_fill}"
    );
}

/// Runtime `n` keeps the loop live while `xs` never leaves `total`.
#[test]
fn short_lived_counted_array_literal_should_elide_allocations_at_o2() {
    let context = Context::create();
    let src = "\
fn total(k: i64) -> i64 {
    let xs = [[k, 2], [3]]
    xs[0][0] + xs.len()
}
fn sum(n: i64) -> i64 {
    let mut s = 0
    for k in 0..n {
        s += total(k)
    }
    s
}
fn main(args: [string]) {
    print(sum(args.len()))
}
";
    let module = optimized_after(&context, src, OptLevel::O2, |module| {
        keep_functions(module, "sum");
        let ir = module.print_to_string().to_string();
        let total = function_body(&ir, "@sisu.total(");
        assert_eq!(total.matches("@sisu_alloc_small(").count(), 3, "{total}");
    });
    let ir = module.print_to_string().to_string();
    let sum = function_body(&ir, "@sisu.sum(");
    assert_eq!(sum.matches("@sisu_alloc_small(").count(), 0, "{sum}");
    assert_eq!(sum.matches("@sisu_alloc").count(), 0, "{sum}");
}

/// GIVEN a three-variant enum `Color` and an `Option`-shaped enum `MaybeColor` wrapping `Color`
/// WHEN the compiler emits unoptimized IR for `code(c: Color)` and `maybe_code(m: MaybeColor)`
/// THEN `code`'s tag load carries `!range` with `[0, 3)` and `!noundef`
/// AND `maybe_code`'s `holds_at` niche tag load carries no `!range`
#[test]
fn enum_tag_load_should_mark_variant_range_and_skip_optional_niche() {
    let context = Context::create();
    let src = "\
enum Color {
    Red
    Green
    Blue
}
enum MaybeColor {
    Empty
    Full(Color)
}
fn code(c: Color) -> i64 {
    match c {
        Red => 10
        Green => 20
        Blue => 30
    }
}
fn maybe_code(m: MaybeColor) -> i64 {
    match m {
        Full(v) => code(v)
        Empty => 99
    }
}
fn main() {
    print(maybe_code(MaybeColor.Empty))
    print(maybe_code(MaybeColor.Full(Color.Blue)))
}
";
    let ir = compiled(&context, src).print_to_string().to_string();

    let code_body = function_body(&ir, "define internal i64 @sisu.code(");
    let tag_var = code_body
        .lines()
        .find_map(|line| {
            let rest = line.split("icmp eq i8 ").nth(1)?;
            let mut parts = rest.split(',');
            let lhs = parts.next()?.trim();
            let rhs = parts.next()?.trim();
            (rhs == "0").then_some(lhs)
        })
        .unwrap_or_else(|| panic!("expected `icmp eq i8 <v>, 0` in\n{code_body}"));
    let tag_load = code_body
        .lines()
        .find(|line| line.trim().starts_with(&format!("{tag_var} = load i8,")))
        .unwrap_or_else(|| panic!("expected load of `{tag_var}` in\n{code_body}"));
    assert!(
        tag_load.contains("!noundef "),
        "variant tag load should carry `!noundef`: {tag_load}"
    );
    let range_id = tag_load
        .split("!range ")
        .nth(1)
        .and_then(|rest| rest.split([',', ' ']).next())
        .unwrap_or_else(|| panic!("variant tag load should carry `!range`: {tag_load}"));
    let expected_node = format!("{range_id} = !{{i8 0, i8 3}}");
    assert!(
        ir.lines().any(|line| line.trim() == expected_node),
        "expected metadata `{expected_node}` for `{tag_load}` in\n{ir}"
    );

    let maybe_body = function_body(&ir, "define internal i64 @sisu.maybe_code(");
    let niche_var = maybe_body
        .lines()
        .find_map(|line| {
            let rest = line.split("icmp ne i8 ").nth(1)?;
            let mut parts = rest.split(',');
            let lhs = parts.next()?.trim();
            let rhs = parts.next()?.trim();
            (rhs == "3").then_some(lhs)
        })
        .unwrap_or_else(|| panic!("expected `icmp ne i8 <v>, 3` in\n{maybe_body}"));
    let niche_load = maybe_body
        .lines()
        .find(|line| line.trim().starts_with(&format!("{niche_var} = load i8,")))
        .unwrap_or_else(|| panic!("expected load of `{niche_var}` in\n{maybe_body}"));
    assert!(
        !niche_load.contains("!range "),
        "optional niche load must not carry variant `!range`: {niche_load}"
    );
}

/// Small constant allocations (up to 128 pointer words) use `sisu_alloc_small`. Larger constant
/// allocations and dynamic sizes use `sisu_alloc_fast`. Alignments over 8 and `--rc-checks`
/// fall back to `sisu_alloc` and `sisu_free`.
#[test]
fn fast_alloc_should_pick_small_for_bounded_constants_and_fast_for_large_or_dynamic() {
    let context = Context::create();
    // 125 `i64` elements + 24-byte header = 1024 bytes (exact upper bound on 64-bit).
    let fit_items = vec!["0"; 125].join(", ");
    // 126 `i64` elements + 24-byte header = 1032 bytes (exceeds 1024 bytes).
    let wide_items = vec!["0"; 126].join(", ");
    let src = format!(
        "fn make_fit() -> [i64] {{ [{fit_items}] }}\n\
         fn make_wide() -> [i64] {{ [{wide_items}] }}\n\
         fn make_dyn(n: i64) -> [i64] {{ [0; n] }}\n\
         fn main() {{}}\n"
    );

    let ir = compiled(&context, &src).print_to_string().to_string();
    assert!(
        function_body(&ir, "@sisu.make_fit(").contains("call ptr @sisu_alloc_small(i64 1024)"),
        "{ir}"
    );
    assert!(
        function_body(&ir, "@sisu.make_wide(").contains("call ptr @sisu_alloc_fast(i64 1032)"),
        "{ir}"
    );
    assert!(
        function_body(&ir, "@sisu.make_dyn(").contains("@\"sisu_rc.fill.[i64]\"("),
        "{ir}"
    );
    assert!(
        function_body(
            &ir,
            "define internal { ptr, ptr, i64 } @\"sisu_rc.fill.[i64]\"("
        )
        .contains("call ptr @sisu_alloc_fast("),
        "{ir}"
    );

    // Under `--rc-checks`, every allocation and free uses the checked runtime entry points.
    let checked = compiled_with(&context, &src, true)
        .print_to_string()
        .to_string();
    assert!(
        function_body(&checked, "@sisu.make_fit(")
            .contains("call ptr @sisu_alloc(i64 1024, i64 8)"),
        "{checked}"
    );
    assert!(
        !checked.contains("@sisu_alloc_small(")
            && !checked.contains("@sisu_alloc_fast(")
            && !checked.contains("@sisu_alloc_zeroed(")
            && !checked.contains("@sisu_free_fast("),
        "{checked}"
    );
}

/// GIVEN functions filling scalar arrays (`[i64]`, `[f64]`, `[f32]`, `[bool]`, `[char]`)
///   and a non-scalar array (`[string]`)
/// WHEN compiled without `--rc-checks`
/// THEN each scalar fill helper branches on all-zero bits and calls `@sisu_alloc_zeroed` with no
///   fill loop, while `[string]` does not call `@sisu_alloc_zeroed`.
/// Float fills bitcast before comparing, so `-0.0` stays on the loop path.
/// The declaration carries `allockind("alloc,zeroed")` and `"alloc-family"="sisu-fast"`.
/// AND under `--rc-checks`, no call to `@sisu_alloc_zeroed` is emitted
#[test]
fn zeroed_array_fill_should_use_alloc_zeroed_for_zero_scalar_fillers() {
    let context = Context::create();
    let src = "\
fn ints(n: i64) -> [i64] { [0; n] }
fn f64s(n: i64) -> [f64] { [0.0; n] }
fn f32s(n: i64) -> [f32] { [0.0; n] }
fn bools(n: i64) -> [bool] { [false; n] }
fn chars(n: i64) -> [char] { ['\\0'; n] }
fn strings(n: i64) -> [string] { [\"\"; n] }
fn main() {}
";
    let ir = compiled(&context, src).print_to_string().to_string();
    let zeroed_decl = ir
        .lines()
        .find(|line| line.starts_with("declare ") && line.contains("@sisu_alloc_zeroed("))
        .unwrap_or_else(|| panic!("missing @sisu_alloc_zeroed declaration in\n{ir}"));
    let group = zeroed_decl
        .split_whitespace()
        .last()
        .filter(|tok| tok.starts_with('#'))
        .unwrap_or_else(|| panic!("missing attribute group on {zeroed_decl}"));
    let attrs = ir
        .lines()
        .find(|line| line.starts_with(&format!("attributes {group} =")))
        .unwrap_or_else(|| panic!("missing {group} body in\n{ir}"));
    assert!(attrs.contains("allockind(\"alloc,zeroed\")"), "{attrs}");
    assert!(attrs.contains("\"alloc-family\"=\"sisu-fast\""), "{attrs}");

    for (symbol, bitcast) in [
        ("sisu_rc.fill.[i64]", None),
        ("sisu_rc.fill.[f64]", Some("bitcast double")),
        ("sisu_rc.fill.[f32]", Some("bitcast float")),
        ("sisu_rc.fill.[bool]", None),
        ("sisu_rc.fill.[char]", None),
    ] {
        let header = ir
            .lines()
            .find(|line| line.starts_with("define ") && line.contains(&format!("@\"{symbol}\"(")))
            .unwrap_or_else(|| panic!("missing @\"{symbol}\" in\n{ir}"));
        let body = function_body(&ir, header);
        if let Some(cast) = bitcast {
            assert!(body.contains(cast), "{symbol}: missing {cast:?} in\n{body}");
        }
        assert!(
            body.contains("icmp uge i64") && body.contains(", 131072"),
            "{symbol}: missing 128 KiB size threshold guard in\n{body}"
        );
        let (_, after_zero) = body
            .split_once("fill.zero:")
            .unwrap_or_else(|| panic!("{symbol}: missing fill.zero block in\n{body}"));
        let (zero_block, _) = after_zero
            .split_once("fill.nonzero:")
            .unwrap_or_else(|| panic!("{symbol}: missing fill.nonzero block in\n{body}"));
        assert!(
            zero_block.contains("call ptr @sisu_alloc_zeroed("),
            "{symbol}: fill.zero did not call @sisu_alloc_zeroed:\n{zero_block}"
        );
        assert!(
            !zero_block.contains("array.head:"),
            "{symbol}: fill.zero should not contain a fill loop:\n{zero_block}"
        );
    }

    let strings_header = ir
        .lines()
        .find(|line| line.starts_with("define ") && line.contains("@\"sisu_rc.fill.[string]\"("))
        .unwrap_or_else(|| panic!("missing @\"sisu_rc.fill.[string]\" in\n{ir}"));
    let strings_body = function_body(&ir, strings_header);
    assert!(
        !strings_body.contains("@sisu_alloc_zeroed("),
        "non-scalar [string] fill must not call @sisu_alloc_zeroed:\n{strings_body}"
    );
    assert!(
        strings_body.contains("call ptr @sisu_alloc_fast("),
        "non-scalar [string] fill should call @sisu_alloc_fast:\n{strings_body}"
    );

    let checked = compiled_with(&context, src, true)
        .print_to_string()
        .to_string();
    assert!(
        !checked.contains("@sisu_alloc_zeroed("),
        "--rc-checks must not call @sisu_alloc_zeroed:\n{checked}"
    );
    assert!(
        function_body(
            &checked,
            "define internal { ptr, ptr, i64 } @\"sisu_rc.fill.[i64]\"("
        )
        .contains("call ptr @sisu_alloc("),
        "{checked}"
    );
}

/// GIVEN constant small zero fill `[0; 10]`, large zero fill `[0; 20_000]`, and large
///   negative-zero fill `[-0.0; 20_000]`
/// WHEN optimized at `-O2`
/// THEN the small fill calls `@sisu_alloc_fast` and not `@sisu_alloc_zeroed`.
/// The large zero fill calls `@sisu_alloc_zeroed` without `memset`.
/// The large `-0.0` fill does not call `@sisu_alloc_zeroed`.
#[test]
fn zeroed_array_fill_should_gate_alloc_zeroed_by_size_at_o2() {
    let context = Context::create();
    let optimize_src = |src: &str| {
        optimized_at(&context, src, OptLevel::O2)
            .print_to_string()
            .to_string()
    };

    let small = optimize_src("fn main() { print([0; 10]) }");
    assert!(
        !small.contains("@sisu_alloc_zeroed("),
        "small zero fill should not call @sisu_alloc_zeroed at -O2:\n{small}"
    );
    assert!(
        small.contains("@sisu_alloc_fast("),
        "small zero fill should call @sisu_alloc_fast at -O2:\n{small}"
    );

    let large = optimize_src("fn main() { print([0; 20_000]) }");
    assert!(
        large.contains("@sisu_alloc_zeroed("),
        "large zero fill should call @sisu_alloc_zeroed at -O2:\n{large}"
    );
    assert!(
        !large.contains("llvm.memset"),
        "large zero fill should not emit memset at -O2:\n{large}"
    );

    let neg = optimize_src("fn main() { print([-0.0; 20_000]) }");
    assert!(
        !neg.contains("@sisu_alloc_zeroed("),
        "large -0.0 fill should not call @sisu_alloc_zeroed at -O2:\n{neg}"
    );
}

/// Constant zero-sized allocations and alignments above 8 fall back to `sisu_alloc` and
/// `sisu_free`.
#[test]
fn fast_alloc_should_fall_back_for_zero_size_or_high_alignment() {
    let context = Context::create();
    let program = parse_ok("fn main() {}");
    let (program, diagnostics) = crate::check::check(
        &program,
        &crate::front_end::prelude_program(crate::front_end::PRELUDE_SOURCE),
        "fn main() {}",
        &[],
    );
    let program = program.unwrap_or_else(|| panic!("{diagnostics:?}"));
    let program = crate::mono::instantiate(program).unwrap_or_else(|found| panic!("{found:?}"));
    let mir = mir::build(&program);
    let analyses = Analyses::new(&program, &mir, "fn main() {}");
    let unit = Unit::whole(mir.functions.len());
    let machine = target_machine(OptLevel::O0).expect("host target");
    let codegen = Codegen::new(
        &context,
        &program,
        &mir,
        &analyses,
        &unit,
        "test.sisu",
        "fn main() {}",
        &machine,
        OptLevel::O0,
        false,
    );
    let f = codegen
        .module
        .add_function("probe", context.void_type().fn_type(&[], false), None);
    let entry = context.append_basic_block(f, "entry");
    codegen.builder.position_at_end(entry);
    let i64_ty = context.i64_type();
    let zero = codegen.emit_alloc(i64_ty.const_int(0, false), i64_ty.const_int(8, false), "z");
    codegen.emit_free(zero, i64_ty.const_int(0, false), i64_ty.const_int(8, false));
    let over = codegen.emit_alloc(
        i64_ty.const_int(32, false),
        i64_ty.const_int(16, false),
        "over",
    );
    codegen.emit_free(
        over,
        i64_ty.const_int(32, false),
        i64_ty.const_int(16, false),
    );
    codegen.builder.build_return(None).expect("return");
    let probe_ir = f.print_to_string().to_string();
    assert!(
        probe_ir.contains("call ptr @sisu_alloc(i64 0, i64 8)"),
        "size 0 should fall back to sisu_alloc:\n{probe_ir}"
    );
    assert!(
        probe_ir.contains("call void @sisu_free_fast(ptr %z)"),
        "{probe_ir}"
    );
    assert!(
        probe_ir.contains("call ptr @sisu_alloc(i64 32, i64 16)"),
        "{probe_ir}"
    );
    assert_eq!(
        probe_ir
            .matches("call void @sisu_free(ptr %over, i64 32, i64 16)")
            .count(),
        1,
        "{probe_ir}"
    );
}

/// Without `--rc-checks`, string and array drops call `sisu_free_fast`, so LLVM `-O2` deletes
/// the dead capacity load before freeing.
#[test]
fn fast_drop_should_skip_capacity_load_and_call_sisu_free_fast() {
    let context = Context::create();
    let src = "\
fn drop_both(s: string, a: [i64]) {
    let _s = s
    let _a = a
}
fn main(args: [string]) {
    drop_both(\"a\" + \"b\" + args.len().to_string(), [1, 2, args.len()])
}
";
    let module = optimized_after(&context, src, OptLevel::O2, |module| {
        keep_functions(module, "drop_both");
    });
    let ir = module.print_to_string().to_string();
    let body = function_body(&ir, "@sisu.drop_both(");
    assert!(
        body.contains("@sisu_free_fast("),
        "fast drop should call sisu_free_fast:\n{body}"
    );
    assert_eq!(
        body.matches("load ").count(),
        2,
        "fast drop should load only the two refcounts at -O2:\n{body}"
    );
}

/// `sisu_alloc_small` touches only inaccessible and errno memory, so LLVM `-O2` reuses an element
/// loaded before an unrelated allocation instead of reloading it after.
#[test]
fn fast_alloc_memory_attributes_should_allow_cse_across_allocations_at_o2() {
    let context = Context::create();
    let src = "\
struct Pair {
    sum: i64
    kept: [i64]
}
fn read_across_alloc(a: [i64]) -> Pair {
    let first = a[0]
    let b = [first + 1]
    let second = a[0]
    Pair(sum: first + second, kept: b)
}
fn main(args: [string]) {
    let p = read_across_alloc([args.len()])
    print(p.sum + p.kept[0])
}
";
    let module = optimized_after(&context, src, OptLevel::O2, |module| {
        keep_functions(module, "read_across_alloc");
    });
    let ir = module.print_to_string().to_string();
    let body = function_body(&ir, "@sisu.read_across_alloc(");
    assert!(
        body.contains("@sisu_alloc_small("),
        "escaping allocations should stay:\n{body}"
    );
    assert_eq!(
        body.matches("load i64,").count(),
        1,
        "`a[0]` should be loaded once across `sisu_alloc_small`:\n{body}"
    );
}

#[test]
fn array_pop_on_empty_should_not_call_unique() {
    let context = Context::create();
    let src = "fn f(mut xs: [string]) -> string? {\n    xs.pop()\n}\nfn main() {}";
    let module = compiled(&context, src);
    let ir = module.print_to_string().to_string();
    let caller = function_body(&ir, "@sisu.f(");
    assert!(
        caller.contains("sisu_rc.pop."),
        "caller should invoke out-of-line pop helper:\n{caller}"
    );
    assert!(
        !caller.contains("sisu_rc.unique."),
        "caller should never call unique:\n{caller}"
    );
    let body = function_body(&ir, "define internal void @\"sisu_rc.pop.[string]\"(");
    assert!(
        !body.contains("sisu_rc.unique."),
        "pop helper should never call unique:\n{body}"
    );
    let empty_start = body
        .find("pop.empty")
        .expect("pop.empty block should exist");
    let empty_end = body[empty_start..]
        .find("\n\n")
        .map_or(body.len(), |n| empty_start + n);
    let empty_block = &body[empty_start..empty_end];
    assert!(
        !empty_block.contains("sisu_alloc") && !empty_block.contains("sisu_rc."),
        "empty pop branch should return None with no allocation or RC call:\n{empty_block}"
    );
}

fn has_enum_attr(function: FunctionValue<'_>, name: &str) -> bool {
    let kind = Attribute::get_named_enum_kind_id(name);
    function
        .get_enum_attribute(AttributeLoc::Function, kind)
        .is_some()
}

// r[verify attributes.inline.generic@994f]
#[test]
fn inline_attribute_should_reach_each_definition() {
    let rows = [
        (
            "function",
            "@inline\nfn twice(n: i64) -> i64 { n * 2 }\nfn main() { print(twice(3)) }",
            &["sisu.twice"][..],
            "alwaysinline",
        ),
        (
            "method",
            "struct S {\n    n: i64\n    @inline\n    fn get(self) -> i64 { self.n }\n}\nfn main() { print(S(n: 3).get()) }",
            &["sisu.S.get"],
            "alwaysinline",
        ),
        (
            "generic",
            "@inline\nfn id<T>(x: T) -> T { x }\nfn main() {\n    print(id(1))\n    print(id(\"a\"))\n}",
            &["sisu.id<i64>", "sisu.id<string>"],
            "alwaysinline",
        ),
        (
            "noinline",
            "@noinline\nfn twice(n: i64) -> i64 { n * 2 }\nfn main() { print(twice(3)) }",
            &["sisu.twice"],
            "noinline",
        ),
    ];
    for (row, src, names, attr) in rows {
        let context = Context::create();
        let module = compiled(&context, src);
        for name in names {
            let function = module
                .get_function(name)
                .unwrap_or_else(|| panic!("row `{row}`: missing `{name}`"));
            assert!(
                has_enum_attr(function, attr),
                "row `{row}`: `{name}` should have `{attr}` before passes"
            );
        }
        if attr == "noinline" {
            let context = Context::create();
            let opt = optimized_at(&context, src, OptLevel::O0);
            for name in names {
                let function = opt
                    .get_function(name)
                    .unwrap_or_else(|| panic!("row `{row}`: missing `{name}` after -O0"));
                assert!(
                    has_enum_attr(function, attr),
                    "row `{row}`: `{name}` should keep `{attr}` after -O0"
                );
            }
        }
    }
}

// r[verify attributes.inline.hint@642d]
#[test]
fn inline_call_should_be_gone_at_o0() {
    let context = Context::create();
    let src = "@inline\nfn twice(n: i64) -> i64 { n * 2 }\nfn main() { print(twice(3)) }";
    let module = optimized_at(&context, src, OptLevel::O0);
    let ir = module.print_to_string().to_string();
    let body = function_body(&ir, "@sisu.main(");
    assert!(
        !body.contains("@sisu.twice("),
        "`sisu.main` should not call `@sisu.twice`:\n{body}"
    );
}

// r[verify attributes.inline.hint@642d]
#[test]
fn noinline_call_should_survive_o2() {
    let marked = "@noinline\nfn twice(n: i64) -> i64 { n * 2 }\nfn main() { print(twice((read_line() ?? \"\").len())) }";
    let control = "fn twice(n: i64) -> i64 { n * 2 }\nfn main() { print(twice((read_line() ?? \"\").len())) }";
    let context = Context::create();
    let marked_ir = optimized_at(&context, marked, OptLevel::O2)
        .print_to_string()
        .to_string();
    assert!(
        marked_ir
            .lines()
            .any(|line| line.contains("call ") && line.contains("@sisu.twice(")),
        "`@noinline` call should survive -O2:\n{marked_ir}"
    );
    let control_context = Context::create();
    let control_ir = optimized_at(&control_context, control, OptLevel::O2)
        .print_to_string()
        .to_string();
    assert!(
        !control_ir
            .lines()
            .any(|line| line.contains("call ") && line.contains("@sisu.twice(")),
        "control call should be inlined at -O2:\n{control_ir}"
    );
}

/// GIVEN a callees-first chain of `@inline` functions `f1`..`f4`
/// WHEN codegen emits the module
/// THEN `module.get_functions()` lists `sisu.f4` before `sisu.f1`
#[test]
fn inline_chain_should_be_declared_callers_first() {
    let src = "\
@inline
fn f1(x: i64) -> i64 { x + 1 }
@inline
fn f2(x: i64) -> i64 { f1(x) + 1 }
@inline
fn f3(x: i64) -> i64 { f2(x) + 1 }
@inline
fn f4(x: i64) -> i64 { f3(x) + 1 }
fn main() { print(f4(0)) }
";
    let context = Context::create();
    let module = compiled_at(&context, src, OptLevel::O0);
    let names: Vec<String> = module
        .get_functions()
        .map(|f| f.get_name().to_string_lossy().into_owned())
        .collect();
    let pos = |name: &str| {
        names
            .iter()
            .position(|n| n == name)
            .unwrap_or_else(|| panic!("missing `{name}` in {names:?}"))
    };
    assert!(
        pos("sisu.f4") < pos("sisu.f3")
            && pos("sisu.f3") < pos("sisu.f2")
            && pos("sisu.f2") < pos("sisu.f1"),
        "expected callers-first declaration order in {names:?}"
    );
}

#[test]
fn inline_string_call_should_be_gone_at_o0() {
    let context = Context::create();
    let src =
        "@inline\nfn shout(s: string) -> string { s + \"!\" }\nfn main() { print(shout(\"hi\")) }";
    let module = optimized_at(&context, src, OptLevel::O0);
    let ir = module.print_to_string().to_string();
    let body = function_body(&ir, "@sisu.main(");
    assert!(
        !body.contains("@sisu.shout("),
        "`sisu.main` should not call `@sisu.shout`:\n{body}"
    );
}

#[test]
fn keep_functions_should_skip_an_inline_function() {
    let context = Context::create();
    let src = "@inline\nfn twice(n: i64) -> i64 { n * 2 }\nfn other(n: i64) -> i64 { n + 1 }\nfn main() { print(twice(other(3))) }";
    optimized_after(&context, src, OptLevel::O2, |module| {
        keep_functions(module, "twice,other");
        let twice = module
            .get_function("sisu.twice")
            .expect("the module should define `sisu.twice`");
        let other = module
            .get_function("sisu.other")
            .expect("the module should define `sisu.other`");
        assert!(
            !has_enum_attr(twice, "noinline"),
            "`keep_functions` should skip `@inline` `sisu.twice`"
        );
        assert!(
            has_enum_attr(other, "noinline"),
            "`keep_functions` should mark `sisu.other` `noinline`"
        );
    });
}

#[test]
fn always_inline_should_leave_a_module_without_inline_unchanged() {
    let src = include_str!("../../tests/run/loops.sisu");
    let machine = target_machine(OptLevel::O0).expect("the host is a target");
    let ctx_a = Context::create();
    let mod_a = compiled(&ctx_a, src);
    mod_a
        .run_passes("mem2reg", &machine, PassBuilderOptions::create())
        .expect("mem2reg should run");
    let ctx_b = Context::create();
    let mod_b = compiled(&ctx_b, src);
    mod_b
        .run_passes(
            "always-inline,mem2reg",
            &machine,
            PassBuilderOptions::create(),
        )
        .expect("always-inline,mem2reg should run");
    assert_eq!(
        mod_a.print_to_string().to_string(),
        mod_b.print_to_string().to_string()
    );
}

/// GIVEN a program with class, array and string refcount operations
/// WHEN the compiler emits IR without and with `--rc-checks`
/// THEN without `--rc-checks`, non-string count loads carry `!range [1, 2^63)` and `!noundef`,
/// and string count loads carry wrapping `!range [1, -9223372036854775807)` and `!noundef`
/// AND with `--rc-checks`, count loads carry neither `!range` nor `!noundef`
#[test]
fn live_count_loads_should_carry_range_and_noundef_without_rc_checks() {
    let context = Context::create();
    let src = "\
fn touch(b: [i64], s: string, t: string) -> string {
    let b2 = b
    let s2 = s
    print(b[0] + b2[0])
    s + s2 + t
}
fn main() {
    print(touch([1], \"hi\", \"!\"))
}
";
    let ir = compiled_with(&context, src, false)
        .print_to_string()
        .to_string();

    let retain = function_body(&ir, "define internal void @sisu_rc.retain(");
    let retain_load = retain
        .lines()
        .find(|line| line.contains("= load i64, ptr ") && line.contains("!tbaa "))
        .unwrap_or_else(|| panic!("missing header count load in @sisu_rc.retain:\n{retain}"));
    assert!(
        retain_load.contains("!noundef "),
        "non-string count load should carry `!noundef`: {retain_load}"
    );
    let range_id = retain_load
        .split("!range ")
        .nth(1)
        .and_then(|rest| rest.split([',', ' ']).next())
        .unwrap_or_else(|| panic!("non-string count load should carry `!range`: {retain_load}"));
    let non_string_range = format!("{range_id} = !{{i64 1, i64 -9223372036854775808}}");
    assert!(
        ir.lines().any(|line| line.trim() == non_string_range),
        "expected `{non_string_range}` for `{retain_load}` in\n{ir}"
    );

    for header in [
        "define internal void @sisu_rc.retain.string(",
        "define internal { ptr, ptr, i64 } @sisu_rc.concat.string(",
    ] {
        let body = function_body(&ir, header);
        let load = body
            .lines()
            .find(|line| line.contains("= load i64, ptr ") && line.contains("!tbaa "))
            .unwrap_or_else(|| panic!("missing header count load in {header}:\n{body}"));
        assert!(
            load.contains("!noundef "),
            "string count load should carry `!noundef`: {load}"
        );
        let id = load
            .split("!range ")
            .nth(1)
            .and_then(|rest| rest.split([',', ' ']).next())
            .unwrap_or_else(|| panic!("string count load should carry `!range`: {load}"));
        let wrapping = format!("{id} = !{{i64 1, i64 -9223372036854775807}}");
        assert!(
            ir.lines().any(|line| line.trim() == wrapping),
            "expected wrapping `{wrapping}` for `{load}` in\n{ir}"
        );
    }

    let checked_ir = compiled_with(&context, src, true)
        .print_to_string()
        .to_string();
    for header in [
        "define internal void @sisu_rc.retain(",
        "define internal void @sisu_rc.retain.string(",
    ] {
        let body = function_body(&checked_ir, header);
        for line in body.lines().filter(|line| line.contains("load i64, ptr")) {
            assert!(
                !line.contains("!range ") && !line.contains("!noundef "),
                "`--rc-checks` must omit `!range` and `!noundef` on count loads: {line}"
            );
        }
    }
}

/// GIVEN reads of non-optional counted values, optional counted values, and a `take_apart` move
/// WHEN the compiler emits unoptimized IR without and with `--rc-checks`
/// THEN proven-live non-optional loads carry `!nonnull` and `!noundef`, optional and `release_at`
/// loads do not, and `--rc-checks` omits `!nonnull` everywhere
#[test]
fn proven_live_loads_should_mark_nonnull_only_for_non_optional_counted_types() {
    fn nonnull_in(body: &str) -> Vec<&str> {
        body.lines()
            .filter(|line| line.contains("load ptr,") && line.contains("!nonnull "))
            .collect()
    }
    let context = Context::create();
    let src = "\
struct Holder {
    live: [i64]
    maybe: [i64]?
    maybe_arr: [i64]?
}
enum OptLeaf {
    Empty
    Full([i64])
}
enum Pair {
    Both([i64], [i64])
    Empty
}
fn read_live(h: Holder, grid: [[f64]], o: OptLeaf) -> i64 {
    let a = h.live
    let row = grid[0]
    let from_enum = match o {
        Full(x) => x.len()
        Empty => 0
    }
    a.len() + row.len() + from_enum
}
fn read_optional(h: Holder) -> i64 {
    let m = h.maybe
    let ma = h.maybe_arr
    (m?.len() ?? 0) + (ma?.len() ?? 0)
}
fn take_one(p: Pair) -> [i64] {
    match p {
        Both(first, _) => first
        Empty => []
    }
}
fn main() {
    let l = [7]
    let h = Holder(live: l, maybe: l, maybe_arr: [1, 2])
    print(read_live(h, [[1.0]], OptLeaf.Full(l)))
    print(read_optional(h))
    print(take_one(Pair.Both([1], [2])).len())
}
";
    let ir = compiled_with(&context, src, false)
        .print_to_string()
        .to_string();

    let live_body = function_body(&ir, "define internal i64 @sisu.read_live(");
    let nonnull_loads = nonnull_in(live_body);
    // `h.live` (array block), `grid[0]` (array block), and `OptLeaf.Full(x)` (array block).
    assert!(
        nonnull_loads.len() >= 3 && nonnull_loads.iter().all(|line| line.contains("!noundef ")),
        "expected >= 3 `!nonnull !noundef` loads in read_live, got {nonnull_loads:?}:\n{live_body}"
    );

    let opt_body = function_body(&ir, "define internal i64 @sisu.read_optional(");
    assert!(
        nonnull_in(opt_body).is_empty(),
        "optional loads must never carry `!nonnull`:\n{opt_body}"
    );

    // `take_one` moves `first` with `!nonnull`, zeroes its slot, and releases the enum via
    // `@sisu_rc.release.Pair`, whose `load_value` must NOT carry `!nonnull`.
    let take_body = function_body(&ir, "define internal { ptr, ptr, i64 } @sisu.take_one(");
    let zeroed_slot = take_body
        .lines()
        .find_map(|line| {
            line.trim()
                .strip_prefix("store { ptr, ptr, i64 } zeroinitializer, ptr ")?
                .split(',')
                .next()
        })
        .unwrap_or_else(|| {
            panic!(
                "expected `store {{ ptr, ptr, i64 }} zeroinitializer, ptr <slot>` in:\n{take_body}"
            )
        });
    assert!(
        take_body.lines().any(|line| {
            line.contains("= load ptr, ptr ")
                && line.contains("!nonnull ")
                && line.contains("!noundef ")
        }),
        "binding move from `{zeroed_slot}` in `take_apart` should mark `!nonnull !noundef`:\n{take_body}"
    );
    let release_pair = function_body(&ir, "define internal void @sisu_rc.release.Pair(");
    assert!(
        nonnull_in(release_pair).is_empty(),
        "`release_at` loads in `@sisu_rc.release.Pair` must not carry `!nonnull`:\n{release_pair}"
    );

    let checked_ir = compiled_with(&context, src, true)
        .print_to_string()
        .to_string();
    let checked_live = function_body(&checked_ir, "define internal i64 @sisu.read_live(");
    assert!(
        !checked_live.contains("!nonnull "),
        "`--rc-checks` must omit `!nonnull` on live loads:\n{checked_live}"
    );
}

/// GIVEN a loop summing a nested `[[f64]]` array
/// WHEN LLVM optimizes the module at `-O2`
/// THEN the inner loop folds away retain, release, null checks and `sisu_free*` calls
#[test]
fn nested_array_loop_should_fold_retain_release_and_free_at_o2() {
    let context = Context::create();
    let src = "\
fn sum_grid(g: [[f64]]) -> f64 {
    let mut total = 0.0
    for i in 0..g.len() {
        let row = g[i]
        for j in 0..row.len() {
            total += row[j]
        }
    }
    total
}
fn main(args: [string]) {
    let last = if args.len() > 0 { 3.0 } else { 4.0 }
    let row = [1.0, 2.0, last]
    print(sum_grid([row, row]))
}
";
    let module = optimized_after(&context, src, OptLevel::O2, |module| {
        keep_functions(module, "sum_grid");
    });
    let ir = module.print_to_string().to_string();
    let body = function_body(&ir, "@sisu.sum_grid(");
    for forbidden in [
        "@sisu_rc.retain",
        "@sisu_rc.release",
        "@sisu_free",
        "icmp eq ptr",
    ] {
        assert!(
            !body.contains(forbidden),
            "`sum_grid` should fold away `{forbidden}` at -O2:\n{body}"
        );
    }
}

/// GIVEN a loop that retains and releases each element of `[string]` (which may hold static or
/// heap-allocated strings)
/// WHEN LLVM optimizes the module at `-O2`
/// THEN the wrapping `!range [1, -9223372036854775807)` proves `count + 1 - 1 != 0` and deletes
/// the `@sisu_rc.drop.string` / `@sisu_free*` call inside the loop
#[test]
fn string_retain_release_pair_should_fold_drop_at_o2() {
    let context = Context::create();
    let src = "\
fn total_len(ss: [string]) -> i64 {
    let mut total = 0
    for i in 0..ss.len() {
        let s = ss[i]
        total += s.len()
    }
    total
}
fn main(args: [string]) {
    print(total_len([\"static\", \"a\" + args.len().to_string()]))
}
";
    let module = optimized_after(&context, src, OptLevel::O2, |module| {
        keep_functions(module, "total_len");
    });
    let ir = module.print_to_string().to_string();
    let body = function_body(&ir, "@sisu.total_len(");
    for forbidden in [
        "@sisu_rc.drop.string",
        "@sisu_free",
        "@sisu_rc.retain.string",
    ] {
        assert!(
            !body.contains(forbidden),
            "`total_len` should fold away `{forbidden}` at -O2:\n{body}"
        );
    }
}

/// GIVEN equality comparisons on `[u8]`, `[i64]`, `[char]`, `[bool]` and `[f64]`
/// WHEN the compiler emits their `@sisu_rc.eq.[T]` helpers
/// THEN the four flat scalar arrays call `@memcmp` (scaling `len` when size > 1), while `[f64]`
/// keeps its `fcmp oeq` loop for `NaN` and `-0.0`
#[test]
fn flat_scalar_array_eq_should_call_memcmp_and_keep_f64_loop() {
    let context = Context::create();
    let src = "\
fn eq_all(
    a8: [u8], b8: [u8],
    ai: [i64], bi: [i64],
    ac: [char], bc: [char],
    ab: [bool], bb: [bool],
    af: [f64], bf: [f64]
) -> bool {
    a8 == b8 && ai == bi && ac == bc && ab == bb && af == bf
}
fn main() {
    let b: [u8] = [1]
    print(eq_all(b, b, [1], [1], ['a'], ['a'], [true], [true], [1.0], [1.0]))
}
";
    let ir = compiled(&context, src).print_to_string().to_string();

    for (ty, expected_mul) in [
        ("[u8]", None),
        ("[bool]", None),
        ("[char]", Some(", 4")),
        ("[i64]", Some(", 8")),
    ] {
        let header = format!("define internal i1 @\"sisu_rc.eq.{ty}\"(");
        let body = function_body(&ir, &header);
        assert!(
            body.contains("call i32 @memcmp("),
            "{ty} eq helper should call @memcmp:\n{body}"
        );
        if let Some(scale) = expected_mul {
            assert!(
                body.lines()
                    .any(|line| line.contains("mul nuw i64 ") && line.trim_end().ends_with(scale)),
                "{ty} eq helper should scale bytes with `mul nuw i64 ...{scale}`:\n{body}"
            );
        } else {
            assert!(
                !body.contains("mul "),
                "{ty} eq helper should pass `len` directly:\n{body}"
            );
        }
    }

    let f64_body = function_body(&ir, "define internal i1 @\"sisu_rc.eq.[f64]\"(");
    assert!(
        !f64_body.contains("@memcmp("),
        "`[f64]` eq helper must not call @memcmp:\n{f64_body}"
    );
    assert!(
        f64_body.contains("fcmp oeq double"),
        "`[f64]` eq helper should compare elements with `fcmp oeq double`:\n{f64_body}"
    );
}

/// GIVEN a loop that reads a class field `cfg.step` across string formatting (`sisu_write_int`)
/// and array growth (`sisu_realloc`)
/// WHEN LLVM optimizes the module at `-O2`
/// THEN the audited `memory(...)` attributes let LLVM keep `cfg.step` in a register instead of
/// reloading it on every iteration
#[test]
fn runtime_memory_attrs_should_allow_cse_across_format_and_realloc_at_o2() {
    let context = Context::create();
    let src = "\
fn grow_with_step(cfg: [i64], n: i64) -> [i64] {
    let mut out: [i64] = []
    for i in 0..n {
        out.push(i + cfg[0])
    }
    out
}
fn format_with_step(cfg: [i64], x: i64) -> string {
    let a = cfg[0]
    let s = \"{x}\"
    let b = cfg[0]
    \"{s}:{a + b}\"
}
fn main(args: [string]) {
    let cfg = [args.len() + 1]
    let out = grow_with_step(cfg, args.len() + 5)
    print(out.len())
    print(format_with_step(cfg, out[0]))
}
";
    let module = optimized_after(&context, src, OptLevel::O2, |module| {
        keep_functions(module, "grow_with_step");
        keep_functions(module, "format_with_step");
    });
    let ir = module.print_to_string().to_string();
    let loads_of = |body: &str, ptr: &str| {
        body.lines()
            .filter(|line| line.contains(&format!("load i64, ptr {ptr},")))
            .count()
    };

    let fmt_body = function_body(&ir, "@sisu.format_with_step(");
    assert!(fmt_body.contains("@sisu_write_int("), "{fmt_body}");
    // `cfg[0]` is loaded once before `sisu_write_int` and that SSA value is reused for `a + b`.
    let (lhs, rhs) = fmt_body
        .lines()
        .find_map(|line| {
            let args = line
                .split("@llvm.sadd.with.overflow.i64(")
                .nth(1)?
                .split(')')
                .next()?;
            let mut parts = args.split(',').map(|part| part.trim().strip_prefix("i64 "));
            Some((parts.next()??, parts.next()??))
        })
        .unwrap_or_else(|| panic!("expected `sadd.with.overflow.i64` in:\n{fmt_body}"));
    assert_eq!(lhs, rhs, "`a + b` should reuse one SSA value:\n{fmt_body}");
    let step_ptr = fmt_body
        .lines()
        .find_map(|line| {
            line.trim()
                .strip_prefix(&format!("{lhs} = load i64, ptr "))?
                .split(',')
                .next()
        })
        .unwrap_or_else(|| panic!("expected `{lhs}` from `load i64` in:\n{fmt_body}"));
    assert_eq!(loads_of(fmt_body, step_ptr), 1, "{fmt_body}");

    let grow_body = function_body(&ir, "@sisu.grow_with_step(");
    assert!(grow_body.contains("@sisu_realloc("), "{grow_body}");
    // `cfg[0]` is loaded once in the entry/preheader across `sisu_realloc`.
    let cfg_data = grow_body
        .lines()
        .next()
        .and_then(|sig| sig.split(',').next()?.split_whitespace().last())
        .unwrap_or_else(|| panic!("expected first parameter in:\n{grow_body}"));
    assert_eq!(loads_of(grow_body, cfg_data), 1, "{grow_body}");
}

#[test]
fn i32_array_should_load_i32_with_four_byte_stride() {
    // GIVEN a function indexing `[i32]` and a caller with a run-time index
    let src = "@noinline\nfn at(xs: [i32], i: i64) -> i32 { xs[i] }\n\
               fn main(args: [string]) { print(at([1, 2, 3], args.len() - 1)) }";
    let context = Context::create();

    // WHEN the module is compiled and optimized at -O2
    let module = optimized_at(&context, src, OptLevel::O2);
    let ir = module.print_to_string().to_string();
    let body = function_body(&ir, "@sisu.at(");

    // THEN the load reads an `i32` indexed by `i32` elements (4-byte stride)
    let index_param = body
        .lines()
        .next()
        .and_then(|sig| sig.rsplit_once(')')?.0.split_whitespace().last())
        .unwrap_or_else(|| panic!("expected index parameter in:\n{body}"));
    let load_ptr = body
        .lines()
        .find_map(|line| line.split("load i32, ptr ").nth(1)?.split(',').next())
        .unwrap_or_else(|| panic!("expected `load i32` in:\n{body}"));
    let gep = body
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with(&format!("{load_ptr} = getelementptr ")))
        .unwrap_or_else(|| panic!("expected GEP defining `{load_ptr}` in:\n{body}"));
    assert!(
        (gep.contains("[4 x i8],") || gep.contains("i32,"))
            && gep.ends_with(&format!(", i64 {index_param}")),
        "expected 4-byte stride GEP by `{index_param}`, got `{gep}`\n{body}"
    );
}

#[test]
fn f32_array_should_load_float_with_four_byte_stride() {
    // GIVEN a function indexing `[f32]` and a caller with a run-time index
    let src = "@noinline\nfn at(xs: [f32], i: i64) -> f32 { xs[i] }\n\
               fn main(args: [string]) { print(at([1.0, 2.0, 3.0], args.len() - 1)) }";
    let context = Context::create();

    // WHEN the module is compiled and optimized at -O2
    let module = optimized_at(&context, src, OptLevel::O2);
    let ir = module.print_to_string().to_string();
    let body = function_body(&ir, "@sisu.at(");

    // THEN the load reads a `float` indexed by 4-byte stride
    let index_param = body
        .lines()
        .next()
        .and_then(|sig| sig.rsplit_once(')')?.0.split_whitespace().last())
        .unwrap_or_else(|| panic!("expected index parameter in:\n{body}"));
    let load_ptr = body
        .lines()
        .find_map(|line| line.split("load float, ptr ").nth(1)?.split(',').next())
        .unwrap_or_else(|| panic!("expected `load float` in:\n{body}"));
    let gep = body
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with(&format!("{load_ptr} = getelementptr ")))
        .unwrap_or_else(|| panic!("expected GEP defining `{load_ptr}` in:\n{body}"));
    assert!(
        (gep.contains("[4 x i8],") || gep.contains("float,"))
            && gep.ends_with(&format!(", i64 {index_param}")),
        "expected 4-byte stride GEP by `{index_param}`, got `{gep}`\n{body}"
    );
}

#[test]
fn assert_format_helper_should_stay_noinline_and_cold_at_o2() {
    // GIVEN a program with a runtime comparison `assert` on `i64`
    let src = "\
fn main(args: [string]) {
    let n = args.len()
    assert(n != 10000)
    print(n)
}
";
    let context = Context::create();
    let noinline = Attribute::get_named_enum_kind_id("noinline");
    let cold = Attribute::get_named_enum_kind_id("cold");

    // WHEN the module is compiled and optimized at -O2
    let module = optimized_after(&context, src, OptLevel::O2, |module| {
        let helper = module
            .get_function("sisu_assert.format.i64")
            .expect("the module should define `sisu_assert.format.i64`");
        assert!(
            helper
                .get_enum_attribute(AttributeLoc::Function, noinline)
                .is_some(),
            "expected `noinline` on `sisu_assert.format.i64`"
        );
        assert!(
            helper
                .get_enum_attribute(AttributeLoc::Function, cold)
                .is_some(),
            "expected `cold` on `sisu_assert.format.i64`"
        );
    });
    let ir = module.print_to_string().to_string();
    let main_body = function_body(&ir, "@main(");

    // THEN `@main` calls `@sisu_assert.format.i64` out of line from the cold failure block
    let calls = main_body
        .lines()
        .filter(|line| line.contains("call ") && line.contains("@sisu_assert.format.i64("))
        .count();
    assert_eq!(
        calls, 2,
        "expected two calls to `@sisu_assert.format.i64` in:\n{main_body}"
    );
    assert!(
        main_body.contains("call void @sisu_panic_assert_cmp("),
        "expected `@sisu_panic_assert_cmp` call in:\n{main_body}"
    );
    assert!(
        !main_body.contains("alloca [6 x i64]"),
        "expected formatting sink allocas to stay out of line in:\n{main_body}"
    );
}

/// Builds a `Big` struct larger than 256 bytes and a `CallSig` covering all four parameter zones.
fn with_all_zones_sig(check: impl FnOnce(&Codegen<'_, '_>, Type, &CallSig<'_>)) {
    let fields = (0..33)
        .map(|i| format!("    f{i}: i64"))
        .collect::<Vec<_>>()
        .join("\n");
    let src =
        format!("struct Big {{\n{fields}\n}}\nfn keep(b: Big) -> i64 {{ b.f0 }}\nfn main() {{}}");
    with_codegen_opt(&src, true, |codegen| {
        let big_ty = codegen
            .mir
            .functions
            .iter()
            .find(|f| f.name == "keep")
            .expect("`keep` should exist in MIR")
            .locals[0]
            .ty;
        let sig = CallSig {
            raw_receiver: true,
            params: &[Type::STRING, big_ty],
            muts: &[false, true],
            prelude_site: true,
            ret: Some(big_ty),
        };
        check(codegen, big_ty, &sig);
    });
}

#[test]
fn call_sig_should_place_all_four_parameter_zones_and_attributes_in_order() {
    // GIVEN a `CallSig` covering all four parameter zones with one `mut` parameter
    with_all_zones_sig(|codegen, _, sig| {
        // WHEN the function is declared through `declare_fn`
        let function = codegen.declare_fn("test.all_zones", sig, Linkage::External);

        // THEN all eight LLVM parameters are placed in order and attributes mark lengths and `mut`
        assert_eq!(function.count_params(), 8);
        let ir = function.print_to_string().to_string();
        let decl = ir.trim();
        assert_eq!(
            decl,
            "declare void @test.all_zones(ptr, ptr, ptr, i64 noundef range(i64 0, -9223372036854775808), ptr noalias noundef nonnull writable dereferenceable(264), ptr, i64, ptr)"
        );
    });
}

#[test]
fn call_sig_should_unpack_entry_params_and_prelude_site_with_sret() {
    // GIVEN a declared function with all four parameter zones including trailing `sret`
    with_all_zones_sig(|codegen, _, sig| {
        let function = codegen.declare_fn("test.unpack", sig, Linkage::External);
        let entry = codegen.context.append_basic_block(function, "entry");
        codegen.builder.position_at_end(entry);

        // WHEN `unpack_entry` decodes the entry parameters
        let unpacked = codegen.unpack_entry(function, sig);

        // THEN receiver, value, in-out `mut`, and prelude zones align without shifting for `sret`
        assert_eq!(
            unpacked.raw_receiver,
            Some(
                function
                    .get_nth_param(0)
                    .expect("param 0 should be the raw receiver")
                    .into_pointer_value()
            )
        );
        assert_eq!(unpacked.values.len(), 2);
        assert_eq!(
            unpacked.values[1],
            function
                .get_nth_param(4)
                .expect("param 4 should be the in-out `Big` pointer")
        );
        assert_eq!(
            unpacked.prelude_site,
            Some((
                function
                    .get_nth_param(5)
                    .expect("param 5 should be the prelude location pointer")
                    .into_pointer_value(),
                function
                    .get_nth_param(6)
                    .expect("param 6 should be the prelude location length")
                    .into_int_value(),
            ))
        );
    });
}

#[test]
fn call_sig_emit_call_should_preserve_assume_len_and_pass_mut_slot() {
    // GIVEN an indirect `CallSig` with a raw receiver, a `mut` parameter, and a `string` return
    with_codegen_opt("fn main() {}", true, |codegen| {
        let ptr = codegen.context.ptr_type(AddressSpace::default());
        let holder_ty = codegen
            .context
            .void_type()
            .fn_type(&[ptr.into(), ptr.into(), ptr.into()], false);
        let holder =
            codegen
                .module
                .add_function("test.mut_slot", holder_ty, Some(Linkage::External));
        let entry = codegen.context.append_basic_block(holder, "entry");
        codegen.builder.position_at_end(entry);
        let callee = holder
            .get_nth_param(0)
            .expect("param 0 should be the indirect callee")
            .into_pointer_value();
        callee.set_name("callee");
        let data = holder
            .get_nth_param(1)
            .expect("param 1 should be the raw receiver")
            .into_pointer_value();
        data.set_name("data");
        let mut_slot = holder
            .get_nth_param(2)
            .expect("param 2 should be the in-out `mut` slot")
            .into_pointer_value();
        mut_slot.set_name("slot");
        let sig = CallSig {
            raw_receiver: true,
            params: &[Type::I64],
            muts: &[true],
            prelude_site: false,
            ret: Some(Type::STRING),
        };

        // WHEN `emit_call` emits the indirect call with `CallArg::MutSlot`
        let res = codegen.emit_call(
            CallTarget::Indirect(callee),
            &sig,
            Some(data),
            &[CallArg::MutSlot(mut_slot)],
            None,
        );
        codegen.builder.build_return(None).expect(POSITIONED);

        // THEN the IR calls indirectly with `%slot`, emits `llvm.assume`, and allocates no slot
        assert!(res.is_some());
        assert!(holder.verify(true));
        let ir = holder.print_to_string().to_string();
        let call_line = ir
            .lines()
            .find(|line| line.contains("call { ptr, ptr, i64 } "))
            .unwrap_or_else(|| panic!("expected indirect call returning string in:\n{ir}"));
        assert!(
            call_line.contains("%callee(ptr %data, ptr %slot)"),
            "expected in-out `mut` pointer in indirect call `{call_line}`\n{ir}"
        );
        assert!(
            ir.contains("@llvm.assume("),
            "expected `llvm.assume` for returned string length in:\n{ir}"
        );
        assert!(
            !ir.contains("alloca"),
            "expected no extra `alloca` when passing `CallArg::MutSlot` in:\n{ir}"
        );
    });
}

#[test]
fn constant_and_masked_shifts_should_elide_range_check_and_helper_call() {
    // GIVEN fixed, masked, foldable-constant, and dynamic shift functions
    // WHEN compiled in raw IR and optimized at `-O2`
    // THEN constant and masked shifts emit no helper, panic, or branch; dynamic calls the helper
    let src = "const W = 9\n\
@noinline\nfn masked64(x: i64, n: i64) -> i64 { x << (n & 63) }\n\
@noinline\nfn masked_commuted(x: i64, n: i64) -> i64 { x << (63 & n) }\n\
@noinline\nfn masked8(b: u8, n: i64) -> u8 { b << (n & 7) }\n\
@noinline\nfn masked_expr(x: i64, n: i64) -> i64 { x << (n & (3 + 4)) }\n\
@noinline\nfn fixed(x: i64) -> i64 { x << 3 }\n\
@noinline\nfn fold_sub(x: i64) -> i64 { x << (W - 1) }\n\
@noinline\nfn fold_mask(x: i64, n: i64) -> i64 { x << (n & (W - 1)) }\n\
@noinline\nfn fold_conv(x: i64) -> i64 { x << i64(u8(1) + u8(2)) }\n\
@noinline\nfn fold_wrap(x: i64) -> i64 { x << i64(wrapping: u64(3)) }\n\
@noinline\nfn dynamic(x: i64, n: i64) -> i64 { x << n }\n\
fn main(args: [string]) {\n\
    let a = args.len()\n\
    print(masked64(a, a))\n\
    print(masked_commuted(a, a))\n\
    print(masked8(u8(1), a))\n\
    print(masked_expr(a, a))\n\
    print(fixed(a))\n\
    print(fold_sub(a))\n\
    print(fold_mask(a, a))\n\
    print(fold_conv(a))\n\
    print(fold_wrap(a))\n\
    print(dynamic(a, a))\n\
}\n";
    let inline_fns = [
        "masked64",
        "masked_commuted",
        "masked8",
        "masked_expr",
        "fixed",
        "fold_sub",
        "fold_mask",
        "fold_conv",
        "fold_wrap",
    ];
    for (opt, level) in [("O0", OptLevel::O0), ("O2", OptLevel::O2)] {
        let context = Context::create();
        let module = if level == OptLevel::O2 {
            optimized_at(&context, src, level)
        } else {
            compiled_at(&context, src, level)
        };
        let ir = module.print_to_string().to_string();
        for name in inline_fns {
            let header = format!("@sisu.{name}(");
            let body = function_body(&ir, &header);
            assert!(
                !body.contains("@sisu.shift."),
                "{opt} {name} should not call shift helper:\n{body}"
            );
            assert!(
                !body.contains("sisu_panic_shift"),
                "{opt} {name} should not call sisu_panic_shift:\n{body}"
            );
            assert!(
                !body.contains("icmp uge"),
                "{opt} {name} should not contain a shift range comparison:\n{body}"
            );
            if opt == "O2"
                || matches!(
                    name,
                    "masked64" | "masked_commuted" | "masked8" | "fixed" | "fold_wrap"
                )
            {
                assert!(
                    !body.contains("br i1 "),
                    "{opt} {name} should not contain a check branch:\n{body}"
                );
            }
        }
        let dyn_body = function_body(&ir, "@sisu.dynamic(");
        assert!(
            dyn_body.contains("@sisu.shift.shl.i64"),
            "{opt} dynamic should call @sisu.shift.shl.i64:\n{dyn_body}"
        );
        let helper = ir
            .split("\ndefine ")
            .find(|block| {
                block
                    .lines()
                    .next()
                    .is_some_and(|head| head.contains("@sisu.shift.shl.i64("))
            })
            .unwrap_or_else(|| panic!("{opt} missing @sisu.shift.shl.i64 definition:\n{ir}"))
            .split("\n}")
            .next()
            .unwrap_or("");
        assert!(
            helper.contains("sisu_panic_shift"),
            "{opt} shift helper should call sisu_panic_shift:\n{helper}"
        );
    }
}

#[test]
fn masked_shift_elision_should_use_settled_width() {
    // GIVEN open integer shifts masked by 10 settled to u8 and u16
    // WHEN compiled to LLVM IR
    // THEN u8 calls the shift helper and u16 emits inline `shl i16`
    let src = "fn as_u8(n: i64) -> u8 {\n    let x = 1 << (n & 10)\n    x\n}\n\
fn as_u16(n: i64) -> u16 {\n    let x = 1 << (n & 10)\n    x\n}\n\
fn main() {}\n";
    let context = Context::create();
    let module = compiled_at(&context, src, OptLevel::O0);
    let ir = module.print_to_string().to_string();
    let u8_body = function_body(&ir, "@sisu.as_u8(");
    assert!(
        u8_body.contains("@sisu.shift.shl.u8"),
        "as_u8 should call @sisu.shift.shl.u8:\n{u8_body}"
    );
    let u16_body = function_body(&ir, "@sisu.as_u16(");
    assert!(
        !u16_body.contains("@sisu.shift."),
        "as_u16 should elide shift helper:\n{u16_body}"
    );
    assert!(
        u16_body.contains("shl i16 "),
        "as_u16 should emit inline `shl i16`:\n{u16_body}"
    );
}

/// GIVEN a struct with a boxed field holding a heap string, copied before overwrite
/// WHEN compiled to LLVM IR at -O0 and -O2 with `@noinline` on `overwrite`
/// THEN -O0 calls `drop_box` without `unique_box`, and -O2 omits `unique_box`, `retain`,
/// and count bumps
#[test]
fn shared_whole_field_boxed_overwrite_should_call_drop_box_without_unique_box() {
    let src = "struct A {\n    p: B\n}\n\
               struct B {\n    _a: A?\n    label: string\n}\n\
               @noinline\n\
               fn overwrite(mut a: A, label: string) {\n\
                   a.p = B(_a: None, label: label)\n\
               }\n\
               fn main() {\n\
                   let seed = read_line() ?? \"old\"\n\
                   let next = read_line() ?? \"new\"\n\
                   let mut s = A(p: B(_a: None, label: seed))\n\
                   let copy = s\n\
                   overwrite(mut s, next)\n\
                   print(copy.p.label)\n\
                   print(s.p.label)\n\
               }\n";
    let context = Context::create();
    let module_o0 = compiled(&context, src);
    let ir_o0 = module_o0.print_to_string().to_string();
    let body_o0 = function_body(&ir_o0, "@sisu.overwrite(");
    assert!(
        body_o0.contains("@sisu_rc.drop_box."),
        "O0 overwrite should call @sisu_rc.drop_box.:\n{body_o0}"
    );
    assert!(
        !body_o0.contains("@sisu_rc.unique_box."),
        "O0 overwrite should omit @sisu_rc.unique_box.:\n{body_o0}"
    );

    let opt_context = Context::create();
    let module_o2 = optimized_at(&opt_context, src, OptLevel::O2);
    let ir_o2 = module_o2.print_to_string().to_string();
    let body_o2 = function_body(&ir_o2, "@sisu.overwrite(");
    assert!(
        !body_o2.contains("@sisu_rc.unique_box."),
        "O2 overwrite should omit @sisu_rc.unique_box.:\n{body_o2}"
    );
    assert!(
        !body_o2.contains("@sisu_rc.retain."),
        "O2 overwrite should omit @sisu_rc.retain.:\n{body_o2}"
    );
    assert!(
        !body_o2
            .lines()
            .any(|l| l.contains("add nuw i64") && l.ends_with(", 1")),
        "O2 overwrite should omit count increments:\n{body_o2}"
    );
}

const STORE_BOXED_DYNAMIC_NONE_SRC: &str = "enum Chain {\n    End\n    Link(i64, Chain?)\n}\n\
               struct ChainPair {\n    out: Chain\n    saved: Chain\n}\n\
               enum Nested {\n    End\n    Link(i64, Nested??)\n}\n\
               struct NestedPair {\n    out: Nested\n    saved: Nested\n}\n\
               @noinline\n\
               fn dyn_opt(c: Chain, drop_next: bool) -> ChainPair {\n\
                   match c {\n\
                       Link(n, Some(inner)) => {\n\
                           let next: Chain? = if drop_next { None } else { Some(Chain.End) }\n\
                           ChainPair(out: Chain.Link(n + 1, next), saved: inner)\n\
                       }\n\
                       other => ChainPair(out: other, saved: Chain.End)\n\
                   }\n\
               }\n\
               @noinline\n\
               fn dyn_nested(x: Nested, drop_outer: bool, drop_inner: bool) -> NestedPair {\n\
                   match x {\n\
                       Link(n, Some(Some(inner))) => {\n\
                           let next: Nested?? = if drop_outer {\n\
                               None\n\
                           } else if drop_inner {\n\
                               Some(None)\n\
                           } else {\n\
                               Some(Some(Nested.End))\n\
                           }\n\
                           NestedPair(out: Nested.Link(n + 1, next), saved: inner)\n\
                       }\n\
                       other => NestedPair(out: other, saved: Nested.End)\n\
                   }\n\
               }\n\
               @noinline\n\
               fn static_some(c: Chain) -> ChainPair {\n\
                   match c {\n\
                       Link(n, Some(inner)) => ChainPair(out: Chain.Link(n + 1, Some(Chain.End)), saved: inner)\n\
                       other => ChainPair(out: other, saved: Chain.End)\n\
                   }\n\
               }\n\
               @noinline\n\
               fn static_nested_some(x: Nested) -> NestedPair {\n\
                   match x {\n\
                       Link(n, Some(Some(inner))) => NestedPair(out: Nested.Link(n + 1, Some(Some(Nested.End))), saved: inner)\n\
                       other => NestedPair(out: other, saved: Nested.End)\n\
                   }\n\
               }\n\
               fn main() {\n\
                   let seed = read_line() ?? \"ok\"\n\
                   let drop_flag = seed.len() > 0\n\
                   print(dyn_opt(Chain.Link(1, Some(Chain.End)), drop_flag).out)\n\
                   print(dyn_nested(Nested.Link(1, Some(Some(Nested.End))), drop_flag, !drop_flag).out)\n\
                   print(dyn_nested(Nested.Link(1, Some(Some(Nested.End))), !drop_flag, drop_flag).out)\n\
                   print(static_some(Chain.Link(1, Some(Chain.End))).out)\n\
                   print(static_nested_some(Nested.Link(1, Some(Some(Nested.End)))).out)\n\
               }\n";

/// GIVEN `@noinline` rewrites returning `ChainPair`/`NestedPair` for dynamic `None` or
/// `Some(None)` and static `Some`/`Some(Some)`
/// WHEN compiled to LLVM IR at -O0 and -O2
/// THEN -O0 calls `@sisu_rc.free.` in `box.none` and `layer.none` across all four functions
/// AND -O2 reaches `@sisu_free` or `@sisu_free_fast` from `box.none` and `layer.none` on dynamic
/// `None`, while omitting those blocks and all free calls on static `Some`
#[test]
fn store_boxed_with_token_should_free_on_dynamic_none() {
    let has_free = |text: &str| text.contains("@sisu_free(") || text.contains("@sisu_free_fast(");
    let block_calls_rc_free = |body: &str, label: &str| {
        let blks = blocks(body);
        block_lines(&blks, label)
            .iter()
            .any(|line| line.contains("@sisu_rc.free."))
    };
    let reaches_free = |body: &str, label: &str| {
        let blks = blocks(body);
        reachable(&blks, label)
            .into_iter()
            .any(|name| block_lines(&blks, name).iter().any(|line| has_free(line)))
    };

    let context = Context::create();
    let module_o0 = compiled(&context, STORE_BOXED_DYNAMIC_NONE_SRC);
    let ir_o0 = module_o0.print_to_string().to_string();
    let opt_o0 = function_body(&ir_o0, "@sisu.dyn_opt(");
    let nested_o0 = function_body(&ir_o0, "@sisu.dyn_nested(");
    let static_o0 = function_body(&ir_o0, "@sisu.static_some(");
    let static_nested_o0 = function_body(&ir_o0, "@sisu.static_nested_some(");
    assert!(
        block_calls_rc_free(opt_o0, "box.none"),
        "O0 dyn_opt box.none should call @sisu_rc.free.:\n{opt_o0}"
    );
    assert!(
        block_calls_rc_free(nested_o0, "layer.none") && block_calls_rc_free(nested_o0, "box.none"),
        "O0 dyn_nested layer.none and box.none should call @sisu_rc.free.:\n{nested_o0}"
    );
    assert!(
        block_calls_rc_free(static_o0, "box.none"),
        "O0 static_some box.none should call @sisu_rc.free. before O2:\n{static_o0}"
    );
    assert!(
        block_calls_rc_free(static_nested_o0, "layer.none")
            && block_calls_rc_free(static_nested_o0, "box.none"),
        "O0 static_nested_some layer.none and box.none should call @sisu_rc.free. before O2:\n{static_nested_o0}"
    );

    let opt_context = Context::create();
    let module_o2 = optimized_at(&opt_context, STORE_BOXED_DYNAMIC_NONE_SRC, OptLevel::O2);
    let ir_o2 = module_o2.print_to_string().to_string();
    let opt_o2 = function_body(&ir_o2, "@sisu.dyn_opt(");
    let nested_o2 = function_body(&ir_o2, "@sisu.dyn_nested(");
    let static_o2 = function_body(&ir_o2, "@sisu.static_some(");
    let static_nested_o2 = function_body(&ir_o2, "@sisu.static_nested_some(");
    assert!(
        reaches_free(opt_o2, "box.none"),
        "O2 dyn_opt box.none should reach @sisu_free or @sisu_free_fast:\n{opt_o2}"
    );
    assert!(
        reaches_free(nested_o2, "layer.none") && reaches_free(nested_o2, "box.none"),
        "O2 dyn_nested layer.none and box.none should reach @sisu_free or @sisu_free_fast:\n{nested_o2}"
    );
    for (name, body) in [
        ("static_some", static_o2),
        ("static_nested_some", static_nested_o2),
    ] {
        assert!(
            !body.contains("box.none:")
                && !body.contains("layer.none:")
                && !has_free(body)
                && !body.contains("@sisu_rc.free."),
            "O2 {name} should omit box.none, layer.none, and all free calls:\n{body}"
        );
    }
}

/// GIVEN a named function value, an optional function value, and a struct `Big` over 256 bytes
/// WHEN compiled at `-O0`
/// THEN codegen emits `@sisu.step.value`, `@sisu_rc.release.fn`, a two-pointer optional niche,
/// and an indirect call with an `alloca` result slot
#[test]
fn function_value_should_emit_thunk_release_niche_and_result_slot() {
    use std::fmt::Write as _;
    let fields: String = (0..33).fold(String::new(), |mut out, i| {
        writeln!(out, "    a{i}: i64").expect("writing to a String should not fail");
        out
    });
    let args: String = (0..33)
        .map(|i| format!("a{i}: b.a{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    let src = format!(
        "struct Big {{\n{fields}}}\n\
fn step(x: i64) -> i64 {{\n    x + 1\n}}\n\
fn id_big(b: Big) -> Big {{\n    Big({args})\n}}\n\
fn main() {{\n\
    let opt: ((i64) -> i64)? = step\n\
    if let f = opt {{\n        print(f(1))\n    }}\n\
    let g: (Big) -> Big = id_big\n\
    let b = Big({})\n\
    let out = g(b)\n\
    print(out.a0)\n\
}}\n",
        (0..33)
            .map(|i| format!("a{i}: {i}"))
            .collect::<Vec<_>>()
            .join(", ")
    );
    let context = Context::create();
    let module = compiled_at(&context, &src, OptLevel::O0);
    let ir = module.print_to_string().to_string();
    assert!(
        ir.contains("define internal i64 @sisu.step.value(ptr "),
        "missing @sisu.step.value thunk:\n{ir}"
    );
    assert!(
        ir.contains("@sisu_rc.release.fn("),
        "missing @sisu_rc.release.fn helper:\n{ir}"
    );
    let main_body = function_body(&ir, "@sisu.main(");
    assert!(
        !main_body.contains("{ i1, { ptr, ptr } }"),
        "optional function value should use Pair niche, not a tagged tuple:\n{main_body}"
    );
    assert!(
        main_body.contains("icmp ne ptr "),
        "optional function value should test slot-0 null niche:\n{main_body}"
    );
    assert_eq!(
        main_body
            .lines()
            .filter(|line| line.contains("call void %") && line.contains("%result"))
            .count(),
        1,
        "indirect >256-byte return should pass a result slot on one call:\n{main_body}"
    );
}

#[test]
fn memory_values_should_clear_between_defined_functions() {
    use std::fmt::Write as _;
    // 33 `i64` fields occupy 264 bytes, above `LARGEST_LLVM_VALUE` (256), so `f1` stores in memory.
    let fields: String = (0..33).fold(String::new(), |mut out, i| {
        writeln!(out, "    a{i}: i64").expect("writing to a String should not fail");
        out
    });
    let args = (0..33)
        .map(|i| format!("a{i}: {i}"))
        .collect::<Vec<_>>()
        .join(", ");
    let src = format!(
        "struct Big {{\n{fields}}}\n\
fn f1(b: Big) -> Big {{\n    b\n}}\n\
fn f2(x: i64) -> i64 {{\n    x + 1\n}}\n\
fn main() {{\n    let b = f1(Big({args}))\n    print(b.a0 + f2(1))\n}}\n"
    );
    let context = Context::create();
    let (program, diagnostics) = check_alone(&parse_ok(&src), &src, &[]);
    let program = program.unwrap_or_else(|| panic!("{diagnostics:?}"));
    let program = crate::mono::instantiate(program).unwrap_or_else(|found| panic!("{found:?}"));
    let machine = target_machine(OptLevel::O0).expect("the host is a target");
    let mir = mir::build(&program);
    let analyses = Analyses::new(&program, &mir, &src);
    let unit = Unit::whole(mir.functions.len());
    let mut codegen = Codegen::new(
        &context,
        &program,
        &mir,
        &analyses,
        &unit,
        "test.sisu",
        &src,
        &machine,
        OptLevel::O0,
        false,
    );
    codegen.lay_out_types();
    let mut functions = vec![None; mir.functions.len()];
    for &i in &analyses.inline_order {
        functions[i] = Some(codegen.declare(i, &mir.functions[i]));
    }
    codegen.functions = functions
        .into_iter()
        .map(|f| f.expect("`inline_order` should include every function id"))
        .collect();
    let f1 = mir
        .functions
        .iter()
        .position(|f| f.name == "f1")
        .expect("the program should define `f1`");
    let f2 = mir
        .functions
        .iter()
        .position(|f| f.name == "f2")
        .expect("the program should define `f2`");
    codegen.define(&mir.functions[f1], codegen.functions[f1]);
    assert!(
        !codegen.memory_values.borrow().is_empty(),
        "f1 should populate memory_values for the >256-byte struct"
    );
    codegen.define(&mir.functions[f2], codegen.functions[f2]);
    assert!(
        codegen.memory_values.borrow().is_empty(),
        "f2 should start with an empty memory_values map"
    );
    assert_eq!(
        codegen.memory_values.borrow().capacity(),
        0,
        "f2 should not keep f1's memory_values table capacity"
    );
}

#[test]
fn checked_div_with_constant_divisor_should_fold_inline_at_o2() {
    // GIVEN a `@noinline` function calling `checked_div(10)` on a signed parameter
    let src = "@noinline\nfn d(x: i64) -> i64? { x.checked_div(10) }\n\
fn main() { print(d((read_line() ?? \"\").len() - 50).to_string()) }\n";
    let context = Context::create();
    // WHEN compiled unoptimized and at `-O2`
    let unopt_ir = compiled(&context, src).print_to_string().to_string();
    let unopt_body = function_body(&unopt_ir, "@sisu.d(");
    assert!(
        unopt_body.contains("select "),
        "expected unoptimized `select` guard before -O2:\n{unopt_body}"
    );
    let module = optimized_at(&context, src, OptLevel::O2);
    let ir = module.print_to_string().to_string();
    let body = function_body(&ir, "@sisu.d(");
    // THEN `-O2` folds away the `select` guard and keeps inline `sdiv` with zero helper calls
    assert!(
        !body.contains("select "),
        "expected -O2 to fold away `select`:\n{body}"
    );
    assert!(
        body.contains("sdiv "),
        "expected inline `sdiv` at -O2:\n{body}"
    );
    assert!(
        !body.contains("call "),
        "expected zero helper calls at -O2:\n{body}"
    );
}

#[test]
fn checked_div_and_checked_rem_should_lower_branchlessly() {
    // GIVEN functions calling `checked_div` and `checked_rem`
    let src = "fn d(x: i64, y: i64) -> i64? { x.checked_div(y) }\n\
fn r(x: i64, y: i64) -> i64? { x.checked_rem(y) }\n\
fn main() { print(d(10, 2).to_string()); print(r(10, 3).to_string()) }\n";
    let context = Context::create();
    // WHEN compiled without optimization
    let module = compiled(&context, src);
    let ir = module.print_to_string().to_string();
    // THEN both lower with `select` and zero `br` instructions inside the function body
    for name in ["@sisu.d(", "@sisu.r("] {
        let body = function_body(&ir, name);
        assert!(
            body.contains("select "),
            "expected `select` in {name}:\n{body}"
        );
        assert!(
            !body
                .lines()
                .any(|line| line.trim_start().starts_with("br ")),
            "expected zero `br` instructions in {name}:\n{body}"
        );
    }
}

#[test]
fn to_le_bytes_short_lived_read_should_elide_allocation_at_o2() {
    // GIVEN a function that reads one byte from a short-lived `to_le_bytes()` array
    let src = "\
fn first_byte(x: u32) -> u8 {
    x.to_le_bytes()[0]
}
fn sum(n: i64) -> i64 {
    let mut s = 0
    for k in 0..n {
        s += i64(first_byte(u32(k) ?? 0))
    }
    s
}
fn main() {
    print(sum((read_line() ?? \"\").len() + 4))
}
";
    let context = Context::create();
    // WHEN compiled unoptimized and at `-O2`
    let module = optimized_after(&context, src, OptLevel::O2, |module| {
        keep_functions(module, "sum");
        let ir = module.print_to_string().to_string();
        let body = function_body(&ir, "@sisu.first_byte(");
        assert!(
            body.matches("@sisu_alloc_small(").count() >= 1,
            "expected unoptimized allocation in first_byte:\n{body}"
        );
    });
    // THEN `-O2` elides every `sisu_alloc_small` call in `sum`
    let ir = module.print_to_string().to_string();
    let sum = function_body(&ir, "@sisu.sum(");
    assert_eq!(sum.matches("@sisu_alloc_small(").count(), 0, "{sum}");
}

#[test]
fn from_bytes_should_call_noinline_helper() {
    // GIVEN a function calling `u32.from_le_bytes`
    let src = "\
fn decode(bs: [u8]) -> u32? {
    u32.from_le_bytes(bs)
}
fn main() {
    print(decode([1, 2, 3, 4]).to_string())
}
";
    let context = Context::create();
    // WHEN compiled without optimization
    let module = compiled(&context, src);
    let ir = module.print_to_string().to_string();
    let decode = function_body(&ir, "@sisu.decode(");
    // THEN `decode` calls `@sisu.from_bytes.` and the helper definition carries `noinline`
    assert!(
        decode.contains("call ") && decode.contains("@sisu.from_bytes."),
        "expected call to @sisu.from_bytes.*:\n{decode}"
    );
    let noinline = Attribute::get_named_enum_kind_id("noinline");
    let helper = module
        .get_function("sisu.from_bytes.le.u32")
        .or_else(|| module.get_function("sisu.from_bytes.be.u32"))
        .unwrap_or_else(|| panic!("no @sisu.from_bytes.* definition in\n{ir}"));
    assert!(
        helper
            .get_enum_attribute(AttributeLoc::Function, noinline)
            .is_some(),
        "expected `noinline` on @sisu.from_bytes.*.u32:\n{ir}"
    );
}

#[test]
fn endian_byte_conversions_should_use_alignment_one() {
    // GIVEN functions calling `to_le_bytes` and `from_le_bytes` on `u32`
    let src = "\
fn encode(x: u32) -> [u8] {
    x.to_le_bytes()
}
fn decode(bs: [u8]) -> u32? {
    u32.from_le_bytes(bs)
}
fn main() {
    print(decode(encode(0x1234_5678)).to_string())
}
";
    let context = Context::create();
    // WHEN compiled without optimization
    let ir = compiled(&context, src).print_to_string().to_string();
    let encode = function_body(&ir, "@sisu.encode(");
    let helper_header = ir
        .lines()
        .find(|line| line.starts_with("define ") && line.contains("@sisu.from_bytes."))
        .unwrap_or_else(|| panic!("no @sisu.from_bytes.* definition in\n{ir}"));
    let helper = function_body(&ir, helper_header);
    // THEN both store and load use `align 1`
    assert!(
        encode
            .lines()
            .any(|l| l.contains("store i32") && l.contains("align 1")),
        "expected `store i32 ..., align 1` in encode:\n{encode}"
    );
    assert!(
        helper
            .lines()
            .any(|l| l.contains("load i32") && l.contains("align 1")),
        "expected `load i32 ..., align 1` in helper:\n{helper}"
    );
}

#[test]
fn byte_string_literal_should_emit_alloc_and_copy_bytes() {
    // GIVEN a 32-byte non-empty byte string literal and an empty byte string literal
    let src = "\
fn nonempty() -> [u8] {
    b\"0123456789abcdef0123456789abcdef\"
}
fn empty() -> [u8] {
    b\"\"
}
fn main() {
    let _a = nonempty()
    let _b = empty()
}
";
    let context = Context::create();
    // WHEN compiled without optimization
    let ir = compiled(&context, src).print_to_string().to_string();
    let nonempty = function_body(&ir, "@sisu.nonempty(");
    let empty = function_body(&ir, "@sisu.empty(");
    // THEN nonempty calls `@sisu_alloc_small` once and `@llvm.memcpy` once with zero byte stores
    let alloc_count = nonempty.matches("@sisu_alloc_small(").count();
    let memcpy_count = nonempty.matches("@llvm.memcpy.").count();
    let byte_store_count = nonempty.matches("store i8 ").count();
    assert_eq!(alloc_count, 1, "nonempty:\n{nonempty}");
    assert_eq!(memcpy_count, 1, "nonempty:\n{nonempty}");
    assert_eq!(byte_store_count, 0, "nonempty:\n{nonempty}");
    // AND empty emits zero `@llvm.memcpy` calls
    assert_eq!(empty.matches("@llvm.memcpy.").count(), 0, "empty:\n{empty}");
}

/// Counts `phi` instructions of struct type in `function`.
fn struct_phi_count(function: FunctionValue<'_>) -> usize {
    function
        .get_basic_blocks()
        .into_iter()
        .flat_map(BasicBlock::get_instructions)
        .filter(|instr| {
            instr.get_opcode() == InstructionOpcode::Phi
                && matches!(instr.get_type(), AnyTypeEnum::StructType(_))
        })
        .count()
}

/// Checks that every `call` line in `body` targets a direct `@symbol` callee.
fn assert_no_indirect_calls(body: &str) {
    for line in body.lines().filter(|line| line.contains("call ")) {
        assert!(
            line.split('(')
                .next()
                .is_some_and(|head| head.contains('@')),
            "unexpected indirect call: {line}"
        );
    }
}

#[test]
fn mut_self_large_struct_should_mutate_in_place_without_memcpy() {
    // GIVEN a struct over 256 bytes with two `@noinline` `mut self` methods and a caller
    let fields = (0..33)
        .map(|i| format!("    f{i}: i64"))
        .collect::<Vec<_>>()
        .join("\n");
    let init = (0..33)
        .map(|i| format!("f{i}: {i}"))
        .collect::<Vec<_>>()
        .join(", ");
    let src = format!(
        "\
struct Big {{
    xs: [i64]
{fields}
    @noinline
    fn bump(mut self, delta: i64) {{
        self.f0 += delta
        self.xs[0] += delta
    }}
    @noinline
    fn step(mut self, delta: i64) -> i64 {{
        self.f1 += 1
        self.bump(delta)
        self.f0 + self.f1 + self.xs[0]
    }}
}}
@noinline
fn run(delta: i64) -> i64 {{
    let mut b = Big(xs: [1, 2], {init})
    b.step(delta)
}}
fn main() {{
    print(run(3))
}}
"
    );
    let context = Context::create();
    // WHEN compiled at `-O2`
    let ir = optimized_at(&context, &src, OptLevel::O2)
        .print_to_string()
        .to_string();
    let step_header = ir
        .lines()
        .find(|line| line.starts_with("define ") && line.contains("@sisu.Big.step("))
        .unwrap_or_else(|| panic!("no @sisu.Big.step definition in\n{ir}"));
    let bump_header = ir
        .lines()
        .find(|line| line.starts_with("define ") && line.contains("@sisu.Big.bump("))
        .unwrap_or_else(|| panic!("no @sisu.Big.bump definition in\n{ir}"));
    // THEN both methods take one `noalias` in-out `self` pointer (no separate out pointer)
    assert_eq!(step_header.matches("ptr ").count(), 1, "{step_header}");
    assert_eq!(bump_header.matches("ptr ").count(), 1, "{bump_header}");
    assert!(step_header.contains("ptr noalias "), "{step_header}");
    assert!(bump_header.contains("ptr noalias "), "{bump_header}");
    // AND neither `step`, `bump`, nor `run` emits any 288-byte struct `memcpy`
    let step_body = function_body(&ir, step_header);
    let bump_body = function_body(&ir, bump_header);
    let run_header = ir
        .lines()
        .find(|line| line.starts_with("define ") && line.contains("@sisu.run("))
        .unwrap_or_else(|| panic!("no @sisu.run definition in\n{ir}"));
    let run_body = function_body(&ir, run_header);
    for (name, body) in [("step", step_body), ("bump", bump_body), ("run", run_body)] {
        assert!(
            !body.contains("i64 288"),
            "{name} should not copy the 288-byte struct:\n{body}"
        );
    }
}

/// Hand-written iterator adapters returning `i64?` must not leave aggregate `phi` nodes in
/// `-O2` IR, because those block jump threading and loop optimization.
#[test]
fn iterator_adapter_pipeline_should_eliminate_struct_phis_at_o2() {
    let src = "\
struct Filter<I: Iterator<Item = i64>> {
    inner: I
}
extend<I: Iterator<Item = i64>> Filter<I>: Iterator {
    type Item = i64
    fn next(mut self) -> i64? {
        while let x = self.inner.next() {
            if x % 3 == 0 {
                return x
            }
        }
        None
    }
}
struct Map<I: Iterator<Item = i64>> {
    inner: I
}
extend<I: Iterator<Item = i64>> Map<I>: Iterator {
    type Item = i64
    fn next(mut self) -> i64? {
        if let x = self.inner.next() {
            return x * x
        }
        None
    }
}
fn sum_iter<I: Iterator<Item = i64>>(move it: I) -> i64 {
    let mut s = it
    let mut total = 0
    while let x = s.next() {
        total += x
    }
    total
}
fn main() {
    let m = Map(inner: Filter(inner: 0..1_000_000))
    print(sum_iter(move m))
}";
    let context = Context::create();
    let module = optimized_at(&context, src, OptLevel::O2);
    let main = module
        .get_function("main")
        .expect("the module should define `main`");
    let ir = module.print_to_string().to_string();
    let body = function_body(&ir, "@main(");
    assert_eq!(struct_phi_count(main), 0, "{body}");
    assert!(!body.contains("@sisu_alloc"), "{body}");
    assert_no_indirect_calls(body);
}

/// Summing an array through a generic `Iterable` bound removes struct `phi` nodes and
/// bounds-check panics at `-O2`, and unrolls on x86-64.
#[test]
fn iterable_sum_should_eliminate_bounds_checks_and_struct_phis_at_o2() {
    let src = "\
fn total<S: Iterable<Item = i64>>(s: S) -> i64 {
    let mut it = s.iter()
    let mut acc = 0
    while let x = it.next() {
        acc += x
    }
    acc
}
fn main() {
    let mut xs = [0; 1_000_000]
    for i in 0..1_000_000 { xs[i] = i }
    print(total(xs))
}";
    let context = Context::create();
    let module = optimized_at(&context, src, OptLevel::O2);
    let main = module
        .get_function("main")
        .expect("the module should define `main`");
    let ir = module.print_to_string().to_string();
    let body = function_body(&ir, "@main(");
    assert_eq!(struct_phi_count(main), 0, "{body}");
    assert!(!body.contains("call void @sisu_panic_bounds("), "{body}");
    let sadd_count = body.matches("@llvm.sadd.with.overflow.i64(").count();
    if cfg!(target_arch = "x86_64") {
        // LLVM enables partial unrolling for `generic` on x86-64, but leaves `UP.Partial` false
        // for `generic` on AArch64.
        assert!(
            sadd_count >= 2,
            "sum loop should unroll at least 2x on x86-64:\n{body}"
        );
    } else {
        assert!(
            sadd_count >= 1,
            "sum loop should keep checked addition:\n{body}"
        );
    }
}

/// GIVEN a tail-recursive function that swaps two small structs across a self-loop
/// WHEN compiled at `-O2`
/// THEN `scalarize_struct_phis` preserves SSA dominance and module verification passes
#[test]
fn self_looping_struct_phis_should_preserve_dominance_at_o2() {
    let src = "\
struct Pair {
    a: i64
    b: i64
}
fn spin(
    b0: bool, b1: bool, b2: bool, b3: bool, b4: bool,
    b5: bool, b6: bool, b7: bool, b8: bool, b9: bool,
    p: Pair, q: Pair
) -> Pair {
    if b0 {
        return spin(b1, b2, b3, b4, b5, b6, b7, b8, b9, b0, q, p)
    }
    p
}
fn main() {
    let out = spin(
        true, false, true, false, true,
        false, true, false, true, false,
        Pair(a: 1, b: 2), Pair(a: 3, b: 4)
    )
    print(out.a)
}";
    let context = Context::create();
    let module = optimized_after(&context, src, OptLevel::O2, |m| keep_functions(m, "spin"));
    module
        .verify()
        .expect("optimized module should pass verification");
}

/// GIVEN synthetic IR with a single self-loop, a nested struct self-loop, duplicate switch edges
/// to the same block, and an untouched function
/// WHEN `scalarize_struct_phis` runs
/// THEN the module verifies, zero struct phis remain, and only changed functions are returned
#[test]
fn scalarize_struct_phis_should_handle_self_loops_and_duplicate_edges() {
    fn build_self_loop<'ctx>(
        context: &'ctx Context,
        module: &Module<'ctx>,
        builder: &Builder<'ctx>,
        name: &str,
        ty: StructType<'ctx>,
        dup_switch: bool,
    ) -> FunctionValue<'ctx> {
        let i64_ty = context.i64_type();
        let f = module.add_function(name, ty.fn_type(&[i64_ty.into(), ty.into()], false), None);
        let entry = context.append_basic_block(f, "entry");
        let loop_bb = context.append_basic_block(f, "loop");
        let exit = context.append_basic_block(f, "exit");
        let tag = f
            .get_nth_param(0)
            .expect("tag param should exist")
            .into_int_value();
        let init = f
            .get_nth_param(1)
            .expect("init param should exist")
            .into_struct_value();
        builder.position_at_end(entry);
        builder
            .build_unconditional_branch(loop_bb)
            .expect("entry branch should build");
        builder.position_at_end(loop_bb);
        let phi = builder.build_phi(ty, "p").expect("struct phi should build");
        let self_val = phi.as_basic_value();
        phi.add_incoming(&[(&init, entry), (&self_val, loop_bb)]);
        if dup_switch {
            phi.add_incoming(&[(&self_val, loop_bb)]);
            let cases = [
                (i64_ty.const_int(0, false), loop_bb),
                (i64_ty.const_int(1, false), loop_bb),
            ];
            builder
                .build_switch(tag, exit, &cases)
                .expect("switch should build");
        } else {
            let cond = builder
                .build_int_compare(IntPredicate::NE, tag, i64_ty.const_zero(), "cond")
                .expect("cond should build");
            builder
                .build_conditional_branch(cond, loop_bb, exit)
                .expect("cond branch should build");
        }
        builder.position_at_end(exit);
        builder
            .build_return(Some(&self_val))
            .expect("return should build");
        f
    }

    let context = Context::create();
    let module = context.create_module("scalarize_cases");
    let builder = context.create_builder();
    let i64_ty = context.i64_type();
    let inner_ty = context.struct_type(&[i64_ty.into(), i64_ty.into()], false);
    let outer_ty = context.struct_type(&[inner_ty.into(), i64_ty.into()], false);

    let f_single = build_self_loop(&context, &module, &builder, "single_self", inner_ty, false);
    let f_nested = build_self_loop(
        &context,
        &module,
        &builder,
        "nested_dup_switch",
        outer_ty,
        true,
    );
    let f_untouched =
        module.add_function("untouched", i64_ty.fn_type(&[i64_ty.into()], false), None);
    let entry3 = context.append_basic_block(f_untouched, "entry");
    builder.position_at_end(entry3);
    let arg3 = f_untouched
        .get_nth_param(0)
        .expect("arg param should exist");
    builder
        .build_return(Some(&arg3))
        .expect("return should build");

    module.verify().expect("input module should verify");
    let changed = scalarize_struct_phis(&module);
    module
        .verify()
        .expect("scalarized module should pass verification");
    let changed_names: Vec<_> = changed
        .iter()
        .map(|f| f.get_name().to_str().expect("name should be utf-8"))
        .collect();
    assert_eq!(changed_names, vec!["single_self", "nested_dup_switch"]);
    assert_eq!(struct_phi_count(f_single), 0);
    assert_eq!(struct_phi_count(f_nested), 0);
}

#[test]
fn mut_array_param_should_check_uniqueness_once_across_writes_at_o2() {
    // GIVEN a `@noinline` function that writes two elements of a `mut` `[u8]` parameter
    let src = "\
@noinline
fn write_two(mut buf: [u8], off: i64, a: u8, b: u8) {
    buf[off] = a
    buf[off + 1] = b
}
fn main() {
    let mut buf: [u8] = [0, 0, 0, 0]
    write_two(mut buf, 1, 7, 9)
    print(buf[1])
    print(buf[2])
}
";
    let context = Context::create();
    // WHEN compiled at `-O2`
    let ir = optimized_at(&context, src, OptLevel::O2)
        .print_to_string()
        .to_string();
    let header = ir
        .lines()
        .find(|line| line.starts_with("define ") && line.contains("@sisu.write_two("))
        .unwrap_or_else(|| panic!("no @sisu.write_two definition in\n{ir}"));
    let body = function_body(&ir, header);
    // THEN `buf` is `noalias` and uniqueness allocates on at most one slow path
    assert!(header.contains("noalias"), "{header}");
    assert_eq!(
        body.matches("@sisu_alloc_fast(").count(),
        1,
        "second write should reuse uniqueness proof:\n{body}"
    );
}

#[test]
fn mut_scalar_param_in_loop_should_mark_writable_dereferenceable_and_sink_store() {
    // GIVEN a `@noinline` loop on `mut pos: i64` and a `@noinline` function taking `mut u: unit`
    let src = "\
@noinline
fn advance(mut pos: i64, src: [u8]) {
    while pos >= 0 && pos < src.len() && src[pos] == 32 {
        pos += 1
    }
}
@noinline
fn touch_unit(mut u: unit) {
    u = {}
}
fn main() {
    let bytes = (read_line() ?? \"   a\").bytes()
    let mut pos = 0
    advance(mut pos, bytes)
    let mut u = {}
    touch_unit(mut u)
    print(pos)
}
";
    let context = Context::create();
    // WHEN compiled before optimization and at `-O2`
    let raw = compiled(&context, src).print_to_string().to_string();
    let unit_header = raw
        .lines()
        .find(|line| line.starts_with("define ") && line.contains("@sisu.touch_unit("))
        .unwrap_or_else(|| panic!("no @sisu.touch_unit definition in\n{raw}"));
    let ir = optimized_at(&context, src, OptLevel::O2)
        .print_to_string()
        .to_string();
    let adv_header = ir
        .lines()
        .find(|line| line.starts_with("define ") && line.contains("@sisu.advance("))
        .unwrap_or_else(|| panic!("no @sisu.advance definition in\n{ir}"));
    // THEN `pos` carries `writable` and `dereferenceable(8)`, and zero-sized `u` carries neither
    assert!(adv_header.contains("writable"), "{adv_header}");
    assert!(adv_header.contains("dereferenceable(8)"), "{adv_header}");
    assert!(!unit_header.contains("writable"), "{unit_header}");
    assert!(!unit_header.contains("dereferenceable"), "{unit_header}");
    // AND `-O2` promotes `%pos` in the loop and sinks the single `store i64` to the return block
    let body = function_body(&ir, adv_header);
    let mut stores_in_body = 0;
    let mut stores_in_exit = 0;
    for block in body.split("\n\n") {
        let stores = block.matches("store i64 ").count();
        if block.contains("ret void") {
            stores_in_exit += stores;
        } else {
            stores_in_body += stores;
        }
    }
    assert_eq!(stores_in_body, 0, "store stayed in loop body:\n{body}");
    assert_eq!(stores_in_exit, 1, "expected one sunk exit store:\n{body}");
}

#[test]
fn multi_index_check_should_emit_bounds_check_for_each_index() {
    let context = Context::create();
    let src = "\
fn check2d(grid: [[i64]], i: i64, j: i64) {
    let _ = grid
    let _ = i
    let _ = j
}
fn main() {
    check2d([[1]], 0, 0)
}
";
    let ir = compiled_from(&context, src, false, |mir| {
        let f = mir
            .functions
            .iter_mut()
            .find(|f| f.name == "check2d")
            .expect("`check2d` should exist");
        let place = Place {
            projections: vec![
                Projection::Index {
                    index: mir::Operand::Read(whole_place(LocalId(1))),
                    span: Span::new(0, 0),
                },
                Projection::Index {
                    index: mir::Operand::Read(whole_place(LocalId(2))),
                    span: Span::new(0, 0),
                },
            ],
            ..whole_place(LocalId(0))
        };
        f.blocks[0].stmts = vec![Statement::Check(place)];
        f.blocks[0].term = Terminator::Return(None);
        f.blocks.truncate(1);
    })
    .print_to_string()
    .to_string();
    let header = ir
        .lines()
        .find(|line| line.starts_with("define ") && line.contains("@sisu.check2d("))
        .unwrap_or_else(|| panic!("no @sisu.check2d definition in\n{ir}"));
    let body = function_body(&ir, header);
    assert_eq!(
        body.matches("@sisu_panic_bounds(").count(),
        2,
        "2D Statement::Check should emit one bounds check per index:\n{body}"
    );
}

#[test]
fn array_fill_should_reuse_count_without_smax_and_assume_largest() {
    // GIVEN functions that fill `[i64]` with `[0; n]` and compare `[0; n].len() == n`, and a
    // function that computes `c * 2` for an index bounded by an `[i64]` array's length
    // WHEN compiled at `-O0` (for raw fill IR) and `-O2` (for length folding and overflow removal)
    // THEN fill emits no `llvm.smax`, reuses `count` without extracting word 2 of `%filled`,
    // assumes `count ule largest()`, `[0; n].len() == n` folds to `ret i1 true`, and `-O2` drops
    // the overflow panic
    let fill_src = "fn build(n: i64) -> [i64] {\n    [0; n]\n}\n\
fn same(n: i64) -> bool {\n    [0; n].len() == n\n}\n\
fn main(args: [string]) {\n    print(build(args.len()).len())\n    print(same(args.len()))\n}\n";
    let context = Context::create();
    let raw = compiled_at(&context, fill_src, OptLevel::O0)
        .print_to_string()
        .to_string();
    let build = function_body(&raw, "@sisu.build(");
    assert!(
        !build.contains("@llvm.smax."),
        "array_fill should not emit llvm.smax:\n{build}"
    );
    assert!(
        !build.contains("extractvalue { ptr, ptr, i64 } %filled, 2"),
        "array_fill should reuse count instead of extracting word 2 of %filled:\n{build}"
    );
    assert!(
        build.contains("@llvm.assume("),
        "array_fill should emit llvm.assume for count range:\n{build}"
    );
    // `i64` elements: `largest() = (i64::MAX - 7 - 24) / 8 = 1152921504606846972`.
    let fill_call = build
        .lines()
        .find(|line| line.contains("@\"sisu_rc.fill.[i64]\"("))
        .unwrap_or_else(|| panic!("missing fill call in\n{build}"));
    let fill_args = fill_call
        .split_once("@\"sisu_rc.fill.[i64]\"(")
        .map_or_else(
            || panic!("missing fill arg list in {fill_call}"),
            |(_, args)| args,
        );
    let count_arg = fill_args
        .split("i64 ")
        .nth(2)
        .and_then(|rest| rest.split(',').next())
        .map_or_else(|| panic!("missing count arg in {fill_call}"), str::trim);
    let expected_cmp = format!("icmp ule i64 {count_arg}, 1152921504606846972");
    assert!(
        build.contains(&expected_cmp),
        "array_fill should pass {count_arg} directly into {expected_cmp}:\n{build}"
    );

    let same_opt = optimized_after(&context, fill_src, OptLevel::O2, |module| {
        keep_functions(module, "same");
        module
            .get_function("sisu.same")
            .expect("the module should define `sisu.same`")
            .set_linkage(Linkage::External);
    })
    .print_to_string()
    .to_string();
    let same = function_body(&same_opt, "@sisu.same(");
    assert!(
        same.contains("ret i1 true"),
        "[0; n].len() == n should fold to ret i1 true at -O2:\n{same}"
    );

    let overflow_src = "fn twice(xs: [i64], c: i64) -> i64 {\n    if c >= 0 && c < xs.len() {\n        c * 2\n    } else {\n        0\n    }\n}\n\
fn main(args: [string]) {\n    print(twice([1, 2, 3], args.len()))\n}\n";
    let opt = optimized_after(&context, overflow_src, OptLevel::O2, |module| {
        keep_functions(module, "twice");
    })
    .print_to_string()
    .to_string();
    let twice = function_body(&opt, "@sisu.twice(");
    assert!(
        !twice.contains("@sisu_panic("),
        "c < [i64].len() should eliminate overflow panic on c * 2 at -O2:\n{twice}"
    );
    assert!(
        !twice.contains("smul.with.overflow"),
        "c < [i64].len() should eliminate smul.with.overflow on c * 2 at -O2:\n{twice}"
    );
}

#[test]
fn cond_or_chain_should_fold_byte_dispatch_into_single_switch() {
    // GIVEN a chained byte-dispatch `if`/`else if` using `||` shaped like `json_scan`
    // WHEN compiled and optimized at `-O2`
    // THEN LLVM `SimplifyCFG` folds the byte comparisons into a single `switch i8`
    let src = "fn classify(b: u8, x: i64) -> i64 {\n\
    if b == 32 || b == 9 || b == 10 || b == 13 {\n\
        x.wrapping_add(11)\n\
    } else if b == 123 {\n\
        x.wrapping_mul(3)\n\
    } else if b == 91 {\n\
        x ^ 91\n\
    } else if b == 125 || b == 93 || b == 58 || b == 44 {\n\
        x.wrapping_sub(7)\n\
    } else if b == 34 {\n\
        x | 255\n\
    } else if b == 116 {\n\
        x.wrapping_add(x.wrapping_mul(5))\n\
    } else if b == 102 {\n\
        x & 65535\n\
    } else if b == 110 {\n\
        x.rotate_left(3)\n\
    } else {\n\
        x.reverse_bits()\n\
    }\n\
}\n\
fn main(args: [string]) {\n\
    print(classify(u8(args.len() & 255) ?? 0, args.len()))\n\
}\n";
    let context = Context::create();
    let ir = optimized_after(&context, src, OptLevel::O2, |module| {
        keep_functions(module, "classify");
        module
            .get_function("sisu.classify")
            .expect("the module should define `sisu.classify`")
            .set_linkage(Linkage::External);
    })
    .print_to_string()
    .to_string();
    let body = function_body(&ir, "@sisu.classify(");
    assert_eq!(
        body.matches("switch i8 ").count(),
        1,
        "byte-dispatch `if`/`else if` with `||` should fold into one switch i8 at -O2:\n{body}"
    );
}

#[test]
fn nonneg_loop_counter_should_eliminate_bounds_check_at_o2() {
    // GIVEN a multi-step `while i < data.len()` loop advancing `i` by `1` or `2` and a negative
    // control that can decrement `i` or index with a parameter
    // WHEN compiled and optimized at `-O2`
    // THEN the non-negative loop emits no `@sisu_panic_bounds`, while the negative control keeps
    // `@sisu_panic_bounds`
    let src = "fn scan_nonneg(data: [u8]) -> i64 {\n\
    let n = data.len()\n\
    let mut i = 0\n\
    let mut sum = 0\n\
    while i < n {\n\
        let b = data[i]\n\
        sum += i64(b)\n\
        if b == 92 {\n\
            i += 2\n\
        } else {\n\
            i += 1\n\
        }\n\
    }\n\
    sum\n\
}\n\
fn scan_param(data: [u8], idx: i64) -> i64 {\n\
    if idx < data.len() {\n\
        i64(data[idx])\n\
    } else {\n\
        0\n\
    }\n\
}\n\
fn main(args: [string]) {\n\
    let data = [u8(1), u8(2), u8(92), u8(4)]\n\
    print(scan_nonneg(data))\n\
    print(scan_param(data, args.len()))\n\
}\n";
    let context = Context::create();
    let ir = optimized_after(&context, src, OptLevel::O2, |module| {
        keep_functions(module, "scan_nonneg");
        keep_functions(module, "scan_param");
        for name in ["sisu.scan_nonneg", "sisu.scan_param"] {
            module
                .get_function(name)
                .expect("the module should define the test function")
                .set_linkage(Linkage::External);
        }
    })
    .print_to_string()
    .to_string();
    let nonneg_body = function_body(&ir, "@sisu.scan_nonneg(");
    assert!(
        !nonneg_body.contains("@sisu_panic_bounds("),
        "multi-step non-negative loop should eliminate @sisu_panic_bounds at -O2:\n{nonneg_body}"
    );
    let param_body = function_body(&ir, "@sisu.scan_param(");
    assert!(
        param_body.contains("@sisu_panic_bounds("),
        "signed parameter index should keep @sisu_panic_bounds at -O2:\n{param_body}"
    );
}

#[test]
fn single_def_masked_shift_should_elide_helper_at_o2() {
    // GIVEN `let bit = cur & 63; w >> bit` and a negative control with `let bit = cur & 64`
    // WHEN compiled and optimized at `-O2`
    // THEN the `cur & 63` shift emits no `@sisu.shift.*` call, while `cur & 64` keeps it
    let src = "fn masked_ok(w: u64, cur: i64) -> u64 {\n\
    let bit = cur & 63\n\
    w >> bit\n\
}\n\
fn masked_wide(w: u64, cur: i64) -> u64 {\n\
    let bit = cur & 64\n\
    w >> bit\n\
}\n\
fn main(args: [string]) {\n\
    print(masked_ok(u64(1), args.len()))\n\
    print(masked_wide(u64(1), args.len()))\n\
}\n";
    let context = Context::create();
    let ir = optimized_after(&context, src, OptLevel::O2, |module| {
        for name in ["masked_ok", "masked_wide"] {
            keep_functions(module, name);
        }
        for name in ["sisu.masked_ok", "sisu.masked_wide"] {
            module
                .get_function(name)
                .expect("the module should define the test function")
                .set_linkage(Linkage::External);
        }
    })
    .print_to_string()
    .to_string();
    let ok_body = function_body(&ir, "@sisu.masked_ok(");
    assert!(
        !ok_body.contains("@sisu.shift."),
        "single-def `cur & 63` shift should emit no @sisu.shift.* call at -O2:\n{ok_body}"
    );
    let wide_body = function_body(&ir, "@sisu.masked_wide(");
    assert!(
        wide_body.contains("@sisu.shift."),
        "single-def `cur & 64` shift should keep @sisu.shift.* call at -O2:\n{wide_body}"
    );
}

#[test]
fn bounds_check_should_use_unsigned_compare_for_field_and_negative_index() {
    // GIVEN array indexing with a struct field `xs[s.idx]` and a negative local `let idx = -1`
    // WHEN compiled to LLVM IR
    // THEN both functions use unsigned `icmp uge i64` and retain `@sisu_panic_bounds`
    let src = "struct S { idx: i64 }\n\
fn proj(xs: [i64], s: S) -> i64 { xs[s.idx] }\n\
fn neg(xs: [i64]) -> i64 {\n\
    let idx = -1\n\
    xs[idx]\n\
}\n\
fn main() {\n\
    print(proj([1, 2], S(idx: 0)))\n\
    print(neg([1, 2]))\n\
}\n";
    let context = Context::create();
    let ir = compiled(&context, src).print_to_string().to_string();
    for name in ["proj", "neg"] {
        let body = function_body(&ir, &format!("@sisu.{name}("));
        assert!(
            body.contains("@sisu_panic_bounds("),
            "{name} should retain @sisu_panic_bounds:\n{body}"
        );
        assert!(
            body.contains("icmp uge i64 "),
            "{name} should use unsigned bounds check:\n{body}"
        );
        assert!(
            !body.contains("icmp sge i64 "),
            "{name} should not use signed bounds check:\n{body}"
        );
    }
}
