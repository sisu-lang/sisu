//! The registry: every diagnostic code, and the message, labels, help and fixes of each.

use std::fmt::Write as _;

use rustc_hash::FxHashSet;

use super::{Diagnostic, Edit, Fix, Severity, Suggestion};
use crate::conformance::CHOICE_DEPTH_LIMIT;
use crate::payload_limit::{self, PAYLOAD_LIMIT_GIB};
use crate::source::Span;
use crate::symbol::Symbol;

/// The code table: each code's variant and number. A number is never reused or changed.
/// A row may name extra `DiagnosticKind` variants after `|` that share its code.
macro_rules! codes {
    ($($variant:ident $(| $alias:ident)* = $code:literal,)*) => {
        /// A diagnostic code.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        #[expect(
            clippy::enum_variant_names,
            reason = "each variant names its diagnostic, as `DiagnosticKind`'s do"
        )]
        pub(crate) enum Code {
            $($variant,)*
        }

        impl Code {
            pub(crate) const ALL: &[Code] = &[$(Code::$variant,)*];

            /// The code as written: `E0001`.
            pub(crate) fn as_str(self) -> &'static str {
                match self {
                    $(Code::$variant => $code,)*
                }
            }

            /// The explanation, `docs/diagnostics/<code>.md`.
            pub(crate) fn explanation(self) -> &'static str {
                match self {
                    $(Code::$variant => include_str!(
                        concat!("../../../../docs/diagnostics/", $code, ".md")
                    ),)*
                }
            }
        }

        impl DiagnosticKind {
            /// The code of the row that names the variant.
            pub(crate) fn code(&self) -> Code {
                match self {
                    $(
                        DiagnosticKind::$variant { .. } $(| DiagnosticKind::$alias { .. })*
                            => Code::$variant,
                    )*
                }
            }
        }
    };
}

codes! {
    AssignToImmutable | PushToImmutable = "E0001",
    UnreachableCode = "W0001",
    NeverReassigned = "W0002",
    TodoLeft = "W0003",
    UnusedValue = "W0004",
    LeadingBinaryMinus = "E0002",
    UnclosedBracket = "E0003",
    BraceOnNewLine = "E0004",
    BracketOnNewLine = "E0005",
    ElseOnNewLine = "E0006",
    UnexpectedClosingBracket = "E0007",
    DigitSeparator = "E0008",
    IntegerTooLarge = "E0009",
    UnexpectedCharacter = "E0010",
    Expected | JumpTakesBlock | LetTakesNoType | RangeBoundMissing | DoubleQuestion = "E0011",
    Var = "E0013",
    FieldComma = "E0015",
    FieldLet = "E0016",
    MethodNeedsSelf = "E0017",
    SelfNotFirst = "E0020",
    AssignToExpression | PushToTemporary = "E0021",
    RangeOutsideFor = "E0023",
    EqualityChain = "E0024",
    ComparisonDirection = "E0025",
    BuiltInName = "E0026",
    NeverConstructed = "E0027",
    NoMain = "E0028",
    MainSignature = "E0029",
    UnknownType = "E0030",
    BodyHasNoValue = "E0031",
    Mismatch | FailMismatch | PatternMismatch | ConvertMismatch | StringGetNeedsRange | ArrayGetTakesIndex | JoinMismatch | UsesDisagree | TypeContainsItself = "E0032",
    BindingNotFound = "E0033",
    DefinedTwice | InheritedRequirement = "E0034",
    ForNeedsArray = "E0035",
    ReturnNeedsValue = "E0036",
    UnexpectedReturnValue = "E0037",
    JumpOutsideLoop = "E0038",
    AlreadyDeclared = "E0039",
    IntegerDoesNotFit = "E0040",
    SelfOutsideMethod = "E0041",
    NegatedU8 = "E0042",
    NoValue | BareBreak = "E0043",
    NeverNone = "E0044",
    CannotCompare = "E0047",
    CoalesceNotOptional = "E0048",
    SafeAccessNotOptional = "E0049",
    CannotInfer | CannotInferAtUse | CannotInferParam | CannotInferSome | CannotInferResult = "E0050",
    UnwrapNeedsOptional = "E0051",
    FunctionNotFound | NotAFunction = "E0052",
    ArgumentCount = "E0053",
    AlreadyConverted = "E0054",
    LabeledArgument | ConversionLabel = "E0055",
    MissingField = "E0056",
    MethodNotField = "E0057",
    FieldNotMethod = "E0058",
    PrintArgument = "E0059",
    PrintNever = "E0061",
    MayBeNone = "E0062",
    NoMember = "E0063",
    TooManyArguments = "E0064",
    ArgumentNeedsLabel = "E0065",
    FieldOutOfOrder = "E0066",
    CannotIndex | StringIndex = "E0068",
    SumNeedsNumbers = "E0069",
    MethodAsFunction = "E0070",
    NestingTooDeep = "E0071",
    InvalidUtf8 = "E0072",
    AssignToSelf = "E0073",
    AssignToFunction = "E0074",
    BasePrefixUpperCase = "E0075",
    BasePrefixWithoutDigits = "E0076",
    DigitOutsideBase = "E0077",
    MutOnUnderscore = "E0078",
    UnderscoreValue = "E0079",
    UnderscoreName = "E0080",
    BlockAsStatement = "E0081",
    JumpInLoopHeader = "E0082",
    ReservedWord = "E0083",
    ConstInFunction = "E0084",
    ConstantType = "E0085",
    ConstantNotKnown = "E0086",
    ConstantOrder = "E0087",
    ConstantPanics = "E0088",
    UnknownEscape = "E0089",
    MalformedUnicodeEscape = "E0090",
    NotScalarValue = "E0091",
    NotOneCodePoint = "E0092",
    LiteralNotClosed = "E0093",
    ArithmeticOnChar = "E0094",
    BraceInString = "E0095",
    EmptyInterpolation = "E0096",
    CommentInInterpolation = "E0097",
    TodoForm = "E0099",
    ConversionInConstant = "E0100",
    FloatNeedsDigits = "E0101",
    ExponentNeedsDigits = "E0102",
    FloatOutOfRange = "E0103",
    NotExactlyF64 = "E0104",
    TypeAsValue | FunctionAsValue | InterfaceAsValue | EnumAsValue | ParamAsValue = "E0105",
    MathIdiom = "E0106",
    PowerOperator = "E0107",
    MalformedFormatSpec = "E0108",
    UnsupportedFormatSpec = "E0109",
    FormatSpecLimit = "E0110",
    PrecisionNeedsF64 = "E0111",
    VariantAfterMethod = "E0112",
    VariantCase = "E0113",
    MixedLabels = "E0114",
    EmptyEnum = "E0115",
    EnumNamedLocal = "E0116",
    BareVariant = "E0117",
    UnknownVariant = "E0118",
    VariantForm = "E0119",
    MemberKind = "E0120",
    EnumField = "E0121",
    MatchIdiom = "E0122",
    PatternForm = "E0123",
    CannotMatch = "E0124",
    NotVariantHere = "E0125",
    ConstantInPattern = "E0126",
    OnlyNamePosition = "E0127",
    SubpatternCount = "E0128",
    BoundTwice = "E0129",
    NonExhaustive = "E0130",
    AlwaysMatches = "E0131",
    ForeignRange | NegativeIndex = "E0132",
    ArmSplit = "E0133",
    InterpolatedPattern = "E0134",
    BadRange = "E0135",
    AlternativeBindings = "E0136",
    TypeArguments = "E0137",
    TypeArgument = "E0138",
    ParamLacks = "E0139",
    InstantiationCycle | ConformanceTooDeep = "E0140",
    BreakValueNotLoop = "E0141",
    LabelClash = "E0142",
    LabelReused = "E0143",
    MissingLabel = "E0144",
    LabelNotOnLoop | UnnamedLabel = "E0145",
    InterfaceBody = "E0146",
    InterfaceAsType = "E0147",
    NotAnInterface = "E0148",
    SelfOutside = "E0149",
    InheritanceCycle = "E0150",
    InheritedArgument = "E0151",
    ConformanceBody = "E0152",
    ConformsTwice = "E0153",
    NotConform = "E0154",
    CannotExtend = "E0155",
    Ambiguous = "E0156",
    BoundTooWide = "E0157",
    NoOperator = "E0159",
    PayloadTooLarge = "E0160",
    AliasCycle = "E0161",
    AliasTooLarge = "E0162",
    TooManyInstances = "E0163",
    CannotBeAny = "E0164",
    AnyForm = "E0165",
    MutMarkerMissing = "E0166",
    MutMarkerNotMut = "E0167",
    MutNotArgument = "E0168",
    MutArgumentNotPlace = "E0169",
    MutArgumentType = "E0170",
    MutPlaceTwice = "E0171",
    LetElseCanFinish = "E0172",
    LetElseValueEndsInBrace = "E0173",
    RefutablePattern = "E0174",
    StructFieldMut = "E0175",
    AttributeForm = "E0176",
    AttributeMisplaced = "E0177",
    AttributeArgument = "E0178",
    UnknownAttribute = "E0179",
    AttributeNotAllowed = "E0180",
    AttributeTwice = "E0181",
    AttributeConflict = "E0182",
    MoveRequired = "E0183",
    UseAfterMove = "E0184",
    CannotMove = "E0185",
    MutParamEmptyAtExit = "E0186",
    MoveOnlyNeedsCopy = "E0187",
    Overlap = "E0188",
    MoveSelfInRequirement = "E0189",
    NoCopyNotAllowed = "E0190",
    CannotDisplay = "E0191",
    TestOnMain = "E0192",
    TestSignature = "E0193",
    CallToTest = "E0194",
    NeedsParentheses = "E0195",
    ShiftOutOfRange = "E0196",
    ProjectionInBinding = "E0197",
    MalformedByteEscape = "E0198",
    NonAsciiInByteLiteral = "E0199",
    MultilineStringDelimiter = "E0200",
    MultilineStringIndent = "E0201",
    AssignToCapture = "E0202",
    ClosureParamType = "E0203",
    ClosureParamCount = "E0204",
    ClosureParamMode = "E0205",
    ForeignSyntax = "E0206",
    OneErrorType = "E0207",
    CatchAllSpelling = "E0208",
    UnusedResult = "E0209",
    BindingInIs = "E0210",
    LetChainOr = "E0211",
    DotVariantNeedsEnum = "E0212",
    CannotFail = "E0213",
    QuestionOnOptional = "E0214",
    QuestionOnPlain = "E0215",
    NoConversion = "E0216",
    NanComparison = "W0005",
    UnreachableArm = "W0006",
    RedundantSemicolon = "W0007",
    UnusedLabel = "W0008",
    WhileTrue = "W0009",
    UnconditionalRecursion = "W0010",
    UnchangedLoopCondition = "W0011",
    UnusedItem | UnusedBlock = "W0012",
    UnusedMember = "W0013",
    UnusedVariable = "W0014",
    PrintsOptional = "W0015",
    WriteToCopy = "W0016",
    Deprecated = "W0017",
}

/// Codes the compiler no longer reports, and their explanations (`docs/diagnostics/README.md`,
/// "Numbers"). `sisu explain` still prints them.
pub(crate) const RETIRED: &[(&str, &str)] = &[
    (
        "E0012",
        include_str!("../../../../docs/diagnostics/E0012.md"),
    ),
    (
        "E0014",
        include_str!("../../../../docs/diagnostics/E0014.md"),
    ),
    (
        "E0018",
        include_str!("../../../../docs/diagnostics/E0018.md"),
    ),
    (
        "E0019",
        include_str!("../../../../docs/diagnostics/E0019.md"),
    ),
    (
        "E0022",
        include_str!("../../../../docs/diagnostics/E0022.md"),
    ),
    (
        "E0045",
        include_str!("../../../../docs/diagnostics/E0045.md"),
    ),
    (
        "E0046",
        include_str!("../../../../docs/diagnostics/E0046.md"),
    ),
    (
        "E0060",
        include_str!("../../../../docs/diagnostics/E0060.md"),
    ),
    (
        "E0067",
        include_str!("../../../../docs/diagnostics/E0067.md"),
    ),
    (
        "E0098",
        include_str!("../../../../docs/diagnostics/E0098.md"),
    ),
    (
        "E0158",
        include_str!("../../../../docs/diagnostics/E0158.md"),
    ),
];

impl Code {
    /// The code `text` names, in either case.
    pub(crate) fn parse(text: &str) -> Option<Code> {
        Code::ALL
            .iter()
            .copied()
            .find(|code| code.as_str().eq_ignore_ascii_case(text))
    }

    /// An `E` code is an error, a `W` code a warning.
    pub(crate) fn severity(self) -> Severity {
        if self.as_str().starts_with('E') {
            Severity::Error
        } else {
            Severity::Warning
        }
    }
}

/// Why an expression has no value (E0043, E0031).
pub(crate) enum NoValueCause {
    /// No reason is known.
    Plain,
    /// The expression never finishes: it is `never`, not `unit`.
    Never,
    /// An `if`, or an `if let`, whose last `else` is missing. `returning` says that a `return` of
    /// a unit function holds it.
    NoElse { if_let: bool, returning: bool },
    /// An `if`, or an `if let`, whose last `else` is missing and whose branch gives `unit` or
    /// never finishes: its value is `unit`. `want` is the type that the context wants, when it
    /// wants one.
    UnitIf { if_let: bool, want: Option<String> },
    /// A call of `name`, a function that returns `unit`, when its declaration is in the
    /// program: `declared` is its name, or the return type that it writes, with that type as
    /// written.
    Call {
        name: String,
        declared: Option<(Span, Option<String>)>,
    },
}

impl NoValueCause {
    /// The words that say the reason: the message of an E0043, the label of an E0031's tail.
    fn reason(&self) -> Option<String> {
        match self {
            NoValueCause::Plain | NoValueCause::Never => None,
            NoValueCause::NoElse { if_let, .. } => Some(format!(
                "this `{}` has no `else`, so it has no value",
                if *if_let { "if let" } else { "if" }
            )),
            NoValueCause::UnitIf { if_let, .. } => Some(format!(
                "this `{}` has no `else`, so its value is `unit`",
                if *if_let { "if let" } else { "if" }
            )),
            NoValueCause::Call { name, .. } => Some(format!("`{name}` returns `unit`")),
        }
    }
}

/// What went wrong, and where: the facts each diagnostic code is built from.
pub(crate) enum DiagnosticKind {
    /// An assignment at `at` to `name`, or to a part of it, which cannot change. `written` says
    /// which part.
    AssignToImmutable {
        name: String,
        at: Span,
        written: Written,
        cause: Immutable,
    },
    /// A `push` at `at` onto `name`, or onto an element of it, which cannot change. With
    /// `method`, it is the call of that `mut self` method on the receiver at `at`.
    PushToImmutable {
        name: String,
        at: Span,
        cause: Immutable,
        method: Option<Symbol>,
    },
    /// A statement at `at` after one that never finishes.
    UnreachableCode { at: Span },
    /// The binding `name`, at `at`, which is a `let mut` or a `mut` parameter, and which nothing
    /// reassigns.
    NeverReassigned {
        name: String,
        at: Span,
        form: NeverReassignedForm,
    },
    /// A binary `-` at `at` that starts a line.
    LeadingBinaryMinus { at: Span },
    /// The `bracket` at `at`, which nothing closes. When `bracket` is `{`, `next_item` is the
    /// next top-level item keyword that starts before a closing `}`.
    UnclosedBracket {
        bracket: char,
        at: Span,
        next_item: Option<Span>,
    },
    /// A `{` at `at` that starts a line; `join`, when the line above can take it, moves it up.
    BraceOnNewLine { at: Span, join: Option<Join> },
    /// A `[` at `at` that starts a line inside brackets, after an expression.
    BracketOnNewLine { at: Span },
    /// An `else` at `at` that starts a line; `of` is what the `else` should follow, and `join`,
    /// when the line above can take it, moves it up.
    ElseOnNewLine {
        at: Span,
        of: ElseOf,
        join: Option<Join>,
    },
    /// A closing `bracket` at `at` with no match; `opened` is the bracket that is open instead.
    UnexpectedClosingBracket {
        bracket: char,
        at: Span,
        opened: Option<(char, Span)>,
    },
    /// A `_` at `at` that is not between digits.
    DigitSeparator { at: Span },
    /// An integer literal whose text as written, `text`, at `at` (starting at `-` when negative),
    /// no integer type holds. `float_help` is true when a decimal literal is finite in an expected
    /// float type.
    IntegerTooLarge {
        text: String,
        at: Span,
        negative: bool,
        float_help: bool,
    },
    /// The `.` at `at` of a float with no digit on one side of it: `1.` or `.5`. `fix` is where
    /// the missing `0` goes, after the `.` in the first form and before it in the second.
    FloatNeedsDigits { at: Span, fix: Span },
    /// The exponent at `at`, from its `e` or `E` through its sign, with no digit after it.
    ExponentNeedsDigits { at: Span },
    /// A float literal at `at` that rounds to infinity in `ty`.
    FloatOutOfRange {
        ty: &'static str,
        at: Span,
        use_at: Option<Span>,
    },
    /// The base prefix at `at` (`0` and `prefix`, an upper case `X`, `B` or `O`). `safe` is
    /// false when the lower case literal may still be rejected, as a bare 2^63 is. It is `None`
    /// after a `.` or `?.`, where the parser takes only a name, so no change of the prefix gives
    /// a clean program.
    BasePrefixUpperCase {
        prefix: char,
        safe: Option<bool>,
        at: Span,
    },
    /// The base prefix at `at` (`0` and `prefix`) with no digits after it.
    BasePrefixWithoutDigits { prefix: char, at: Span },
    /// The `digit`, at `at`, in a literal of base `radix` (2, 8 or 16), which is not a digit there.
    DigitOutsideBase { digit: char, radix: u32, at: Span },
    /// The character `c` at `at`, which Sisu does not use.
    UnexpectedCharacter { c: char, at: Span },
    /// The token `found` at `at`, where `what` should stand.
    Expected {
        what: String,
        found: String,
        at: Span,
    },
    /// `??` with nothing following on the line, where `(x?)?` may be meant.
    DoubleQuestion { found: String, at: Span },
    /// The `return` or `break` `keyword` at `at`, at the end of the header of an `if`, a `while`,
    /// a `for` or a `match`, which took the `{ ... }` of the body as its value. `grouped` is the
    /// header through the jump, for the help that puts it in `( )`; it is `None` for a `break`
    /// that the `( )` would leave in a loop header (E0082) or outside every loop (E0038).
    JumpTakesBlock {
        keyword: &'static str,
        at: Span,
        grouped: Option<String>,
    },
    /// The `: type` at `at` of a `let ... else`, or of a `let` whose pattern is not a name. The
    /// value gives the names their types. `with_else` is whether an `else` follows the value.
    /// After a name, any later-line `else` counts. After a pattern, a later-line `else` counts
    /// only when `join` is set. `join` is the gap before an `else` on a later line, when the
    /// fix can move that `else` after the value.
    LetTakesNoType {
        at: Span,
        with_else: bool,
        join: Option<Span>,
    },
    /// A `var` at `at`, on a field or on a binding.
    Var { at: Span, field: bool },
    /// A `,` at `at` after a `member`. `replacement` is what takes the comma: nothing when it ends
    /// its line or comes before `}`, and `;` otherwise.
    FieldComma {
        at: Span,
        member: Member,
        replacement: String,
    },
    /// A `let` at `at` in front of a field.
    FieldLet { at: Span, rest: LetField },
    /// A method named at `at` with no `self`.
    MethodNeedsSelf { at: Span },
    /// A body or a field at `at` in an interface, which holds signatures only.
    InterfaceBody { at: Span, form: InterfaceBodyForm },
    /// The interface `name`, written as `written` at `at`, where a type belongs. `written` is
    /// `None` for the target of an `extend` block, where a type parameter is no advice.
    InterfaceAsType {
        name: String,
        written: Option<String>,
        at: Span,
        /// Whether the interface can be `any`, which the help then offers.
        any: bool,
        /// How many `?` follow the name, which the `any` the help offers must keep.
        layers: usize,
        /// Whether the name is in the body of a type alias, which takes no bound: the help then
        /// offers `any` only.
        alias: bool,
        /// Whether the name is `Error` as the error type of a result, which an enum or a type
        /// parameter must replace: `any` is no help there.
        error_type: bool,
    },
    /// The type `written` at `at`, which is a `kind` and no interface, where a bound, a
    /// conformance or an inherited interface belongs.
    NotAnInterface {
        written: String,
        at: Span,
        kind: NotInterface,
    },
    /// A `Self` at `at`, outside a class, an enum, an interface and an `extend` block.
    SelfOutside { at: Span },
    /// The interface `name` inherits from itself, `through` the interfaces in between; `at` is
    /// its inheritance list.
    InheritanceCycle {
        name: String,
        at: Span,
        through: Vec<String>,
    },
    /// The type alias `name`, at `at`, which refers to itself, `through` the aliases in between.
    /// `steps` holds each alias of the cycle in order, the alias that it uses, and where it writes
    /// that alias.
    AliasCycle {
        name: String,
        at: Span,
        through: Vec<String>,
        steps: Vec<(String, String, Span)>,
    },
    /// The written type `ty`, at `at`, which names more than `limit` distinct types once the type
    /// aliases in it are replaced.
    AliasTooLarge {
        ty: String,
        at: Span,
        limit: usize,
        /// Whether `limit` is the whole check's, not the written type's.
        check: bool,
    },
    /// `any` at `at`, written in a way that it does not take.
    AnyForm { at: Span, form: AnyFormKind },
    /// The argument at `at` of a call, whose parameter `name` (or 1-based `position` for an
    /// indirect call) is `mut`, and that has no `mut`. `declared` is where the parameter is
    /// declared.
    MutMarkerMissing {
        at: Span,
        name: Option<String>,
        position: usize,
        callee: String,
        declared: Option<Span>,
        fix: MissingFix,
    },
    /// The `mut` at `at` before an argument whose parameter is not `mut`. `fix_end` is the end of
    /// the spaces and tabs after the keyword, for the fix that removes them with it.
    MutMarkerNotMut {
        at: Span,
        fix_end: usize,
        form: NotMutForm,
    },
    /// A `mut` at `at` before an expression that is no argument. `binding` is whether the
    /// expression is the value of a `let` that has no `mut`. `fix_end` ends consecutive same-line
    /// `mut` keywords separated only by spaces and tabs, plus trailing spaces and tabs.
    MutNotArgument {
        at: Span,
        binding: bool,
        fix_end: usize,
    },
    /// The argument at `at`, passed `mut`, that `cause` says is no place. `name` is the root
    /// binding or the field that `cause` is about.
    MutArgumentNotPlace {
        at: Span,
        name: String,
        cause: NotPlace,
    },
    /// The `mut` argument at `at`, written `arg`, whose type `found` is not the type `want` of
    /// the parameter. `name` is the parameter's, and `position` its place, from 1, when it has
    /// no name; `declared` is where it is declared. `promotes` when the place is no optional
    /// and `want` is the optional of its type. `chain` when the place goes through a `?.`.
    MutArgumentType {
        at: Span,
        arg: String,
        name: Option<String>,
        position: usize,
        callee: String,
        found: String,
        want: String,
        declared: Option<Span>,
        /// The parameter's type as it is declared: it names a type parameter where `want` is
        /// the type that inference fixed.
        declared_as: String,
        promotes: bool,
        chain: Option<ChainForm>,
    },
    /// The second `mut` argument of a call, at `second`, that is the place of the first, at
    /// `first`, or holds it, or is held by it. `shown` is the text of the place that is inside
    /// the other, and `inside` the text of the other, for the second form. When the first is the
    /// receiver of a call of the `mut self` method, `receiver` names it and says how they meet.
    MutPlaceTwice {
        first: Span,
        second: Span,
        shown: String,
        inside: Option<String>,
        receiver: Option<(Symbol, ReceiverForm)>,
    },
    /// The `else` block of a `let ... else`, whose `}` is at `at`, which can reach its end.
    LetElseCanFinish { at: Span, in_result: bool },
    /// The value at `at` of a `let ... else`, which ends in `}`.
    LetElseValueEndsInBrace { at: Span },
    /// The pattern at `at`, written `shown`, of a `let` that has no `else`. It can fail to match,
    /// or, with `always`, it matches every value of an enum or an optional.
    RefutablePattern {
        at: Span,
        shown: String,
        always: bool,
    },
    /// A `mut` at `keyword` in front of a field of a struct; the fix removes `remove`, from the
    /// `mut` to the field's name or to a comment before it.
    StructFieldMut { keyword: Span, remove: Span },
    /// A move-only place with no `move` where the place can give up its value.
    MoveRequired {
        name: String,
        at: Span,
        mut_param: bool,
        safe_fix: bool,
        paren: bool,
        for_loop: Option<ForMoveHelp>,
    },
    /// A use of a place that may be empty after a `move`.
    UseAfterMove {
        name: String,
        path: String,
        moved_path: String,
        at: Span,
        moved_at: Span,
        origin: MoveOriginKind,
        reason: EmptyReason,
    },
    /// A place or temporary that cannot give up its value.
    CannotMove {
        name: String,
        at: Span,
        cause: CannotMoveCause,
    },
    /// A `mut` parameter or `mut self` that may be empty at an exit.
    MutParamEmptyAtExit {
        name: String,
        at: Span,
        moved_path: String,
        moved_at: Span,
    },
    /// An access that overlaps a held read, a read binding, a take, or a guard.
    Overlap {
        name: String,
        reached: String,
        at: Span,
        earlier: Span,
        earlier_kind: OverlapEarlier,
    },
    /// A move-only value or type in a position that needs a copy.
    MoveOnlyNeedsCopy {
        ty: String,
        at: Span,
        reason: MoveOnlyReason,
    },
    /// `move self` in an interface requirement.
    MoveSelfInRequirement { at: Span },
    /// `NoCopy` written in a position where it has no meaning.
    NoCopyNotAllowed { at: Span, reason: NoCopyReason },
    /// A move-only value or type without `Display` in `print`, `eprint`, or interpolation.
    CannotDisplay {
        ty: String,
        at: Span,
        is_param: bool,
        can_extend: bool,
    },
    /// Bitwise operators mixed without parentheses (`NeedsParentheses`).
    NeedsParentheses {
        at: Span,
        form: NeedsParenthesesForm,
    },
    /// Known shift amount out of range for an integer type (`ShiftOutOfRange`).
    ShiftOutOfRange {
        at: Span,
        amount: i128,
        ty: &'static str,
        max: u8,
    },
    /// Disallowed associated type projection inside a bound binding (`ProjectionInBinding`).
    ProjectionInBinding {
        written: String,
        at: Span,
        form: ProjectionInBindingForm,
    },
    /// Writing or taking a `mut` reference to a variable captured by a closure (`AssignToCapture`).
    AssignToCapture {
        name: String,
        at: Span,
        closure_at: Span,
        method: Option<String>,
    },
    /// A closure parameter whose type cannot be inferred (`ClosureParamType`).
    ClosureParamType { name: String, at: Span },
    /// A closure parameter count that differs from its expected type (`ClosureParamCount`).
    ClosureParamCount {
        got: usize,
        expected_ty: String,
        want: usize,
        at: Span,
    },
    /// A closure whose parameter mode differs from its expected function type (`ClosureParamMode`).
    ClosureParamMode {
        index: usize,
        actual: ClosureMode,
        expected: ClosureMode,
        expected_ty: String,
        at: Span,
    },
    /// A syntax habit from another language (`ForeignSyntax`).
    ForeignSyntax { form: ForeignSyntaxForm, at: Span },
    /// A result with more than one error type, `T | A | B`: `second` is the second `|` and the
    /// type after it.
    OneErrorType { second: Span },
    /// `any Error`, written or by an alias, as the error type of a result, at `at`.
    #[expect(
        dead_code,
        reason = "Stage 5 reads alias_use to place the AnyError fix"
    )]
    CatchAllSpelling { at: Span, alias_use: bool },
    /// An unused value at `at` whose own type is a result. `call` names the callee when the
    /// expression is a call. `bare_method` is true when `call` is a method name whose receiver is
    /// not a simple path, so the help writes `let _ = ...`. `pass_up` is true when `?` would
    /// type-check at `at`.
    UnusedResult {
        at: Span,
        call: Option<String>,
        bare_method: bool,
        pass_up: bool,
    },
    /// A binding name inside an `is` pattern expression (`E0210`).
    BindingInIs {
        name: String,
        at: Span,
        suggestion: Option<Suggestion>,
    },
    /// An unparenthesized `||` mixed with `let` in an `if` or `while` condition (`E0211`).
    LetChainOr { at: Span },
    /// A `.Variant` expression that cannot resolve an enum type, expects a non-enum, or writes
    /// type arguments (`E0212`).
    DotVariantNeedsEnum { form: DotVariantForm, at: Span },
    /// `fail` or `?` on a result inside a function or closure that does not return a result.
    CannotFail {
        question: bool,
        at: Span,
        target: CannotFailTarget,
        err_ty: Option<String>,
        returns_optional: bool,
    },
    /// `?` on an optional inside a function or closure that does not return an optional.
    QuestionOnOptional {
        found: String,
        at: Span,
        target: CannotFailTarget,
        returns_result: bool,
    },
    /// `?` on a value that is neither a result nor an optional.
    QuestionOnPlain {
        found: String,
        at: Span,
        question: Span,
    },
    /// `fail` or `?` where the error type cannot convert to the enclosing function's error type.
    NoConversion {
        question: bool,
        from: String,
        to: String,
        at: Span,
        ret_span: Option<Span>,
        ret_info: Option<(String, String)>,
        help: Option<NoConversionHelp>,
    },
    /// `fail e` where `e` does not convert to the error type and does not conform to `Error`.
    FailMismatch {
        function: String,
        want: String,
        got: String,
        at: Span,
        ret: String,
        ret_span: Option<Span>,
    },
    /// An attribute at `at` written in another way (`AttributeForm`).
    AttributeForm { at: Span, kind: AttributeFormKind },
    /// An attribute at `at` that marks no declaration (`AttributeMisplaced`). `trailing` is true
    /// when it precedes end of file or a closing `}`.
    AttributeMisplaced { at: Span, trailing: bool },
    /// An attribute argument at `at` that does not fit (`AttributeArgument`).
    AttributeArgument {
        at: Span,
        kind: AttributeArgumentKind,
    },
    /// An attribute name `name` at `at` that the table does not define (`UnknownAttribute`).
    UnknownAttribute {
        name: String,
        at: Span,
        help: UnknownAttributeHelp,
    },
    /// The attribute `attr` at `at` placed on `target`, whose declaration name is at `decl`.
    AttributeNotAllowed {
        attr: &'static str,
        target: &'static str,
        bare_target: &'static str,
        at: Span,
        decl: Span,
        allowed: Vec<String>,
    },
    /// The attribute `attr` written again at `at` on `decl`; the first is at `first`. `remove`
    /// deletes the second when both are written the same.
    AttributeTwice {
        attr: &'static str,
        decl: String,
        at: Span,
        first: Span,
        remove: Option<Span>,
    },
    /// The conflicting attributes `first_name` (at `first`) and `second_name` (at `at`) on `decl`.
    AttributeConflict {
        first_name: &'static str,
        second_name: &'static str,
        decl: String,
        at: Span,
        first: Span,
    },
    /// `@test` at `attr` placed on `main`, whose name is at `at`.
    TestOnMain { at: Span, attr: Span },
    /// A `@test` function at `attr` with an invalid signature part at `at`.
    TestSignature {
        at: Span,
        attr: Span,
        form: TestForm,
    },
    /// A direct call at `at` to a `@test` function named `name`, marked at `defined`.
    CallToTest {
        name: String,
        at: Span,
        defined: Span,
    },
    /// A use at `at` of the deprecated `kind` named `name`, marked `@deprecated` at `attr` with
    /// `reason`.
    Deprecated {
        kind: &'static str,
        name: String,
        reason: Box<str>,
        at: Span,
        attr: Span,
    },
    /// The interface `interface`, as written after `any` at `at`, which cannot be `any`. `owner`
    /// is the interface that has the `reason`: `interface` itself, or one it inherits.
    CannotBeAny {
        interface: String,
        owner: Option<String>,
        reason: NotAny,
        at: Span,
    },
    /// `mono` has passed a generic bound (`kind`) at `limit`. `name` is the generic item with
    /// the most so far when `mono` stops, `count` of them. `at` is the name of that item when
    /// it is the user's, and else the user code that `mono` was lowering.
    TooManyInstances {
        name: String,
        at: Span,
        count: usize,
        limit: usize,
        kind: InstanceLimit,
    },
    /// The argument `arg`, at `at`, of an inherited interface of `interface`, and why it is
    /// rejected.
    InheritedArgument {
        arg: String,
        interface: String,
        at: Span,
        form: InheritedArgumentForm,
    },
    /// The requirement `name` of `interface`, at `at`, which `owner`, an interface that
    /// `interface` inherits, has at `first` already.
    InheritedRequirement {
        name: String,
        interface: String,
        owner: String,
        at: Span,
        first: Span,
        /// Whether `name` is an associated type, not a method.
        assoc: bool,
    },
    /// The conformance of `ty` to `interface`, whose name is at `at`, and what is wrong with it.
    ConformanceBody {
        ty: String,
        interface: String,
        at: Span,
        form: ConformanceForm,
    },
    /// A second conformance of `ty` to `interface`, whose name is at `at`; the first is at
    /// `first`. `generic` when the interface takes type parameters.
    ConformsTwice {
        ty: String,
        interface: String,
        at: Span,
        first: Span,
        generic: bool,
    },
    /// `ty` does not conform to `interface`, which `form` says why that is needed, at `at`.
    NotConform {
        ty: String,
        interface: String,
        at: Span,
        form: NotConformForm,
    },
    /// An `extend` of `written`, at `at`, which is no class or enum.
    CannotExtend {
        written: String,
        at: Span,
        form: CannotExtendForm,
    },
    /// The bound or conformance `written`, written at `at`, with the interfaces it inherits gives
    /// more than `limit` interfaces.
    BoundTooWide {
        kind: WideKind,
        written: String,
        limit: usize,
        at: Span,
    },
    /// The operator `op` on the operand at `at`, of the concrete type `ty`, which has none: the
    /// interface of the operator is missing from `ty`, or from the part `leaf` of it.
    NoOperator {
        ty: String,
        op: String,
        at: Span,
        /// The part of `ty` that has none, when it is not `ty` itself.
        leaf: Option<String>,
        form: NoOperatorForm,
        /// A conformance that the type has already, whose bound fails: the bound as written
        /// there, and where it is.
        needs: Option<(String, Span)>,
    },
    /// The enum `name`, declared at `at`, has a payload that can be 4 GiB or more
    /// (`payload_limit`). Or the struct `name` can be 4 GiB or more, and `kind` says which. A
    /// payload or a struct must be less than 4 GiB. That is the limit of the language for every
    /// alignment, and a value of that size can never be on the stack. `instance` is whether `name`
    /// is an instance of the generic enum declared at `at`. `holder` is the enum of the prelude
    /// that holds `name` inline, when its payload is the one of 4 GiB or more. `used` is the first
    /// expression that uses the instance, when `mono` knows it.
    PayloadTooLarge {
        name: String,
        kind: payload_limit::Kind,
        instance: bool,
        holds: payload_limit::Holds,
        holder: Option<String>,
        at: Span,
        used: Option<Span>,
    },
    /// A call of the method `method` of `receiver`, at `at`, that more than one conformance
    /// could answer: those of `interfaces`. `help` guides the user to pick one when their result
    /// types differ.
    Ambiguous {
        method: String,
        receiver: String,
        interfaces: Vec<String>,
        at: Span,
        help: Option<AmbiguousHelp>,
    },
    /// A `self` at `at` that is not a method's first parameter.
    SelfNotFirst { at: Span },
    /// An assignment at `at` to something that is not a place. `range` is the range index that
    /// the target holds, at `at`: the checker, which knows the type of its base, reports it.
    AssignToExpression {
        at: Span,
        range: Option<RangeTarget>,
    },
    /// A `push` at `at` onto something that is not a place; `range` says which range index it
    /// holds, if any. With `method`, it is the call of that `mut self` method on the receiver at
    /// `at`.
    PushToTemporary {
        at: Span,
        range: Option<RangePush>,
        method: Option<Symbol>,
    },
    /// A range at `at` where it is not allowed, in the way that `form` says.
    RangeOutsideFor { at: Span, form: RangeForm },
    /// A second `==`, `!=` or `is` at `at` in one chain.
    EqualityChain { at: Span, with_is: bool },
    /// A comparison at `at` that turns a chain around.
    ComparisonDirection { at: Span },
    /// The built-in `name`, at `at`, taken by a class, function, constant, enum, variant or
    /// binding.
    BuiltInName {
        name: String,
        at: Span,
        kind: BuiltIn,
    },
    /// The class or enum `name`, which no value can have, reported at `at` for `cause`.
    NeverConstructed {
        name: String,
        at: Span,
        cause: Unbuilt,
    },
    /// A program with no `main`.
    NoMain,
    /// A `main` at `at` that takes anything but nothing or one `[string]`, or returns a value;
    /// or, by `form`, that takes type parameters.
    MainSignature { at: Span, form: MainForm },
    /// The type `name`, at `at`, which is not built in and names no class; or, by `form`, an
    /// associated type that cannot be written there.
    UnknownType {
        name: String,
        at: Span,
        form: UnknownForm,
    },
    /// The function `function`, whose body, ending at `at`, has no value of type `want`. `tail`
    /// is the expression that the body ends in, with the reason that it has no value.
    BodyHasNoValue {
        function: String,
        want: String,
        at: Span,
        tail: Option<(Span, NoValueCause)>,
    },
    /// A value of type `got`, at `at`, where `want` is expected; `fix` is the
    /// rewrite that would fit. `origin` is where the expected type came from, if the report
    /// points at it. `optional_unwrap` notes when `got` is `want?` and gives unwrap help.
    /// `layers` is whether `got` is `want` with two or more `?` layers taken off: a value converts
    /// through one `?` only. `same_iterator_name` is whether both top-level types are distinct
    /// prelude iterators with equal shown names.
    Mismatch {
        want: Expected,
        got: String,
        at: Span,
        origin: Option<MismatchOrigin>,
        fix: Option<MismatchFix>,
        optional_unwrap: OptionalUnwrap,
        layers: bool,
        same_iterator_name: bool,
    },
    /// The members of the join `form`, at `head`, have no one type that each converts to. Each of
    /// `groups` is a type, as written, with the values that have it. Each of `parts` is an
    /// argument of a generic call, at a span, and the type, as written, that it gives the type
    /// parameter. Each of `uses` is an earlier settling use of a local in the join, with the whole
    /// type that use gave the local. `integer_literal` is the closed integer literal of a local
    /// beside an `f64` operand. `interfaces` are the interfaces of the program that each member
    /// fits, and `fix` is the rewrite that would join the members. `same_iterator_name` is whether
    /// two distinct top-level prelude iterators share a shown name.
    JoinMismatch {
        form: JoinFormName,
        head: Span,
        groups: Vec<(String, Vec<Span>)>,
        parts: Vec<(Span, String)>,
        uses: Vec<(Span, String)>,
        integer_literal: Option<Span>,
        interfaces: Vec<String>,
        fix: Option<JoinFix>,
        same_iterator_name: bool,
    },
    /// The uses of the open local `name` give it different types. `at` is the first use that
    /// disagrees, with the whole type `ty` that it gives the local; `others` holds the earlier
    /// use and any further disagreeing groups.
    UsesDisagree {
        name: String,
        at: Span,
        ty: String,
        others: Vec<(Span, String)>,
    },
    /// Unifying an open inference variable at `at` would make its type contain itself.
    TypeContainsItself { name: Option<String>, at: Span },
    /// The binding `name`, at `at`, which no scope holds.
    BindingNotFound {
        name: String,
        at: Span,
        suggestion: Option<Suggestion>,
        /// The start of the `break` whose label fix must wrap the jump in parentheses, as the
        /// jump ends a head.
        wrap: Option<usize>,
    },
    /// A `kind` definition named `name`, at `at`, after an earlier definition of that name,
    /// `first`.
    DefinedTwice {
        kind: Definition,
        name: String,
        at: Span,
        first: Earlier,
        help: Option<DefinedTwiceHelp>,
    },
    /// A `for` over the value at `at`, of type `found`, which is no array or range. `from_zero`
    /// when `0..` before the value makes a range: the value is an `i64`, and its text does not
    /// start with `{`.
    ForNeedsArray {
        found: String,
        at: Span,
        from_zero: bool,
    },
    /// A `return` at `at` with no value, in a function that returns a `want`.
    ReturnNeedsValue { want: String, at: Span },
    /// A `return` with the value at `at`, in a function that returns `unit`. `function` is that
    /// function, when the body belongs to one.
    UnexpectedReturnValue {
        at: Span,
        function: Option<NoReturn>,
    },
    /// A `break` or `continue` (`keyword`) at `at`, outside a loop. `in_closure` adds a note when
    /// a loop encloses the closure body.
    JumpOutsideLoop {
        keyword: &'static str,
        at: Span,
        in_closure: bool,
    },
    /// The parameter `name`, at `at`, which an earlier parameter at `first` already has.
    AlreadyDeclared { name: String, at: Span, first: Span },
    /// The integer literal `text` as written, at `at` (starting at `-` when negative), which does
    /// not fit the integer type `ty` (`min` to `max`). `use_at` is the later use that gave an open
    /// local the type `ty`, if any. `extra_help` adds a second help sentence when appropriate.
    IntegerDoesNotFit {
        text: String,
        ty: &'static str,
        min: i128,
        max: i128,
        signed: bool,
        at: Span,
        use_at: Option<Span>,
        extra_help: Option<IntegerFitHelp>,
    },
    /// The integer literal `text` as written, at `at`, which the `ty` its position expects
    /// does not hold exactly; `nearest` is the text of the `ty` it rounds to.
    NotExactlyF64 {
        text: String,
        nearest: String,
        ty: &'static str,
        at: Span,
    },
    /// A `self` at `at`, outside a method.
    SelfOutsideMethod { at: Span },
    /// A unary `-` at `at` on an unsigned integer of type `ty` (up to `max`). `help` names the
    /// guidance matching the operand and expected type, with no autofix (ADR 0054). `use_at` is the
    /// later use that gave an open local the type `ty`, if any.
    NegatedU8 {
        ty: &'static str,
        max: i128,
        at: Span,
        help: NegatedHelp,
        use_at: Option<Span>,
    },
    /// An expression at `at` that has no value, for the reason `cause`.
    NoValue { at: Span, cause: NoValueCause },
    /// The first bare `break` at `at` of a `loop` whose first `break` with a value whose type is
    /// not `never` is at `valued`.
    BareBreak { at: Span, valued: Span },
    /// A comparison at `at` of a value that is not optional with `None`. `value` is that value's
    /// path as written, when it has one.
    NeverNone { value: Option<String>, at: Span },
    /// A comparison at `at` of a `left` with a `right`. `functions` is true when both are
    /// function values (or an optional function value compared with `Some`).
    CannotCompare {
        left: String,
        right: String,
        at: Span,
        functions: bool,
    },
    /// The left side of a `??`, at `at`, which is not optional. `default` is the `??` and its
    /// default, for the fix that deletes them. It is none when the default has a report.
    CoalesceNotOptional { at: Span, default: Option<Span> },
    /// The receiver at `at` of a `?.`, which is not optional. `value` is its path as written,
    /// when it has one. `access` is everything between the receiver and the member name: the
    /// `?.` and any space or comment around it.
    SafeAccessNotOptional {
        value: Option<String>,
        at: Span,
        access: Span,
    },
    /// A `None` or `[]` (`literal`) at `at` whose type nothing fixes.
    CannotInfer {
        literal: Literal,
        /// What the `let` that the literal initializes writes before its type, for the example.
        binding: Option<String>,
        at: Span,
    },
    /// A use at `at` that needs the type of an open `Any` value at once.
    CannotInferAtUse {
        /// The expression at `at` on one line, when it fits on one line.
        expr: Option<String>,
        /// Earliest local in source order whose open variable this use reads.
        local: Option<String>,
        /// Help shown when no later use gives a concrete type.
        help: Option<CannotInferUseHelp>,
        /// Unsafe fix inserting `: <ty>` after the `let` name when a later use settles the type.
        fix: Option<(Span, String)>,
        at: Span,
    },
    /// A call at `at` of `callee` that binds nothing to its type parameter `param`; `example`
    /// writes the call with its type arguments.
    CannotInferParam {
        param: String,
        callee: String,
        example: String,
        at: Span,
        /// Whether the callee's result type names `param`, which annotating the result then
        /// fixes.
        in_result: bool,
    },
    /// A call of `Some`, or of `Option.Some`, written as `callee` at `at`, whose argument does
    /// not fix the type of its payload.
    CannotInferSome { callee: String, at: Span },
    /// A call of `Ok` or `Err`, named `variant`, at `at`. Its arguments and context do not fix
    /// the type parameter `param` of its `Result`.
    CannotInferResult {
        param: String,
        variant: String,
        at: Span,
    },
    /// The value at `at`, of type `found`, that `keyword` unwraps, and which is not optional.
    UnwrapNeedsOptional {
        keyword: Unwrap,
        found: String,
        at: Span,
        /// Whether the pattern is a literal of the type that `found` names, so that `==` compares
        /// the value with it.
        compare: bool,
    },
    /// A call at `at` of `name`, which names no function.
    FunctionNotFound {
        name: String,
        at: Span,
        suggestion: Option<Suggestion>,
    },
    /// A call at `at` of `name`, which is `what` and no function: a binding, a constant, a type
    /// parameter or an associated type. `hidden` notes when a local hides a function of that name.
    NotAFunction {
        name: String,
        what: String,
        at: Span,
        hidden: Option<HiddenFunction>,
    },
    /// A call at `at` of `name`, which takes `want` arguments (or `want..=want_max` when
    /// `want_max` is `Some`), with `found`. `callee` names the declaration span and any omitted
    /// parameters when known.
    ArgumentCount {
        name: String,
        want: usize,
        want_max: Option<usize>,
        found: usize,
        at: Span,
        callee: Option<CalleeSignature>,
    },
    /// A conversion to `ty` of the value at `at`, which already has that type. `value` is its
    /// path as written, when it has one, and `conversion` is the whole call, with any parentheses
    /// around it. `grouped` is set when the value is more than one term, or a comment lies in the
    /// head or the tail of the call. Then removing the conversion keeps its parentheses.
    /// `labeled` is set when the argument has a label, which the removal would delete along with
    /// its own error, so there is no fix. `head` is the text from the type's name to `at`, in the
    /// parts between its comments, which a grouped removal keeps.
    AlreadyConverted {
        value: Option<String>,
        ty: String,
        at: Span,
        conversion: Span,
        grouped: bool,
        labeled: bool,
        head: Vec<Span>,
    },
    /// A non-number (or unsupported `char`) argument passed to a number conversion.
    ConvertMismatch {
        to: String,
        got: String,
        takes_char: bool,
        takes_string: bool,
        at: Span,
        /// Plain help showing `<to>(i64(<expr>))` for a `char` argument, with no autofix.
        char_through_i64: Option<String>,
    },
    /// A label at `at` on an argument of a call that is not a constructor. A call of a variant
    /// that declares no labels is reported once, at its first label: `variant` holds them all.
    LabeledArgument {
        at: Span,
        variant: Option<VariantLabels>,
    },
    /// A label at `at` on a conversion call (`T(label: x)`).
    ConversionLabel { at: Span, kind: ConversionLabelKind },
    /// A constructor at `at` without the field `field`; `fields` are its class's, in order.
    MissingField {
        field: String,
        fields: Vec<String>,
        at: Span,
    },
    /// The method `name` of `owner`, at `at`, read as a field. `call` is whether adding `()`
    /// is safe to fix it, when it can be added.
    MethodNotField {
        name: String,
        owner: String,
        at: Span,
        call: Option<bool>,
    },
    /// The field `name` of `owner`, at `at`, called as a method. `parens` is the argument list
    /// with no argument and the space before it, when the call has no argument and no type
    /// argument.
    FieldNotMethod {
        name: String,
        owner: String,
        at: Span,
        parens: Option<Span>,
        /// The receiver expression text when the field holds an optional function.
        unwrap_receiver: Option<String>,
    },
    /// A call of `function` (`print`, `eprint` or `dbg`) at `at` with no argument or several.
    /// `join` is the span of the values, and the string that holds them all, when one string can.
    PrintArgument {
        function: &'static str,
        join: Option<(Span, String)>,
        at: Span,
    },
    /// The argument at `at` of a call of `function`, which never finishes.
    PrintNever { function: &'static str, at: Span },
    /// The optional at `at` that a member, an index or a `for` uses as a value. `value` is its
    /// path as written, when it has one. `access` is the `.` before the member, and any space or
    /// comment around it, when a `?.` can take its place. `write` when the member is the target of
    /// an assignment or a `push`: then the `?.` makes the statement do nothing, and has no result.
    MayBeNone {
        value: Option<String>,
        at: Span,
        access: Option<Span>,
        write: bool,
        /// For a `?.` on an optional of an optional: the optional it leaves, which has no members.
        peel: Option<Peel>,
        /// For a `?.` on `S? | E`: the `?` span of the result operator, so the safe fix wraps
        /// `r?` in parentheses before `?.`.
        result_q: Option<Span>,
        /// What the help says to unwrap.
        unwrap: UnwrapHelp,
    },
    /// The `kind` member `name`, at `at`, which `owner` does not have.
    NoMember {
        owner: String,
        kind: Definition,
        name: String,
        at: Span,
        suggestion: Option<Suggestion>,
        /// For a type parameter: the bound that gives the method.
        add: Option<AddBound>,
        /// For a static built-in method called on a value or without `()`.
        static_call: Option<String>,
    },
    /// The constructor argument at `at`, after the last of the `fields` fields of `class`.
    TooManyArguments {
        class: String,
        fields: usize,
        at: Span,
    },
    /// The constructor argument at `at`, without a label; `field` is the field it sets.
    ArgumentNeedsLabel { field: String, at: Span },
    /// The label `found`, at `at`, where the constructor names `field`; `fields` are the
    /// class's, in order.
    FieldOutOfOrder {
        field: String,
        found: String,
        fields: Vec<String>,
        at: Span,
    },
    /// An index into the value at `at`, of type `ty`, which is no array; with `range`, a range
    /// index into one that is neither an array nor a string.
    CannotIndex { ty: String, at: Span, range: bool },
    /// A single index into the string at `at`: a string takes a range index only. `base` is the
    /// string as written on one line, or `None` when it has no such text. `usage` says whether the
    /// index reads or is the target of a write.
    StringIndex {
        at: Span,
        base: Option<String>,
        usage: IndexUsage,
    },
    /// The argument at `at` of a string's `get`, which is no range written in the call: `base` is
    /// the receiver as written on one line, or `None` when it has no such text, and `call` how the
    /// call is written.
    StringGetNeedsRange {
        at: Span,
        base: Option<String>,
        call: GetCall,
    },
    /// The range at `at`, given to an array's `get`, which takes an `i64`. `base` is the receiver
    /// as written, when `base[a..b]` is the help: the receiver is an array and the call is `.`.
    ArrayGetTakesIndex { at: Span, base: Option<String> },
    /// The method `method` at `at`, called on an array or iterable whose element type is `ty`.
    /// Every prelude `Iterable` block that defines `method` binds `Item` to a number type.
    /// `function` is whether the call writes the method as a function, `method(xs)`.
    SumNeedsNumbers {
        method: String,
        ty: String,
        at: Span,
        function: bool,
    },
    /// A call at `at` of the method `name` of an array, a number, a class or an enum as a
    /// function, with its `receiver`.
    MethodAsFunction {
        name: String,
        at: Span,
        receiver: MethodReceiver,
        /// A bound of the method's `extend` block that the receiver's type does not meet: the
        /// method call is an error too, so the report has no fix.
        bound: Option<BlockBound>,
    },
    /// The token at `at`, where the tree passes `limit` levels, and what made it deep.
    NestingTooDeep {
        at: Span,
        limit: usize,
        form: NestingForm,
    },
    /// The first byte at `at` that is not UTF-8, which the text shown in its place replaces.
    InvalidUtf8 { at: Span },
    /// An assignment to the `self` at `at`. A struct or an enum method has the `take` of its
    /// `self`; outside a method, `take` is `None`.
    AssignToSelf { at: Span, take: Option<SelfTake> },
    /// An assignment to `name`, at `at`, which is a function.
    AssignToFunction { name: String, at: Span },
    /// A `let` that binds the `_` at `at`. The fix removes `remove`: the `mut` and the white
    /// space after it, up to a comment.
    MutOnUnderscore { at: Span, remove: Span },
    /// The `_` at `at` where a value belongs. `bind` is whether it starts the plain assignment
    /// `_ = e`, which `let ` in front of it turns into a binding.
    UnderscoreValue { at: Span, bind: bool },
    /// The `_` at `at`, where a name belongs.
    UnderscoreName { at: Span },
    /// The `{` at `at`, which starts a statement.
    BlockAsStatement { at: Span },
    /// A `break` or `continue` (`keyword`) at `at`, in the header of the loop whose keyword is at
    /// `loop_at`.
    JumpInLoopHeader {
        keyword: &'static str,
        at: Span,
        loop_at: Span,
    },
    /// The word `word` at `at`, which a later version of Sisu gives a meaning.
    ReservedWord { word: &'static str, at: Span },
    /// The `const` at `at`, which starts a statement.
    ConstInFunction { at: Span },
    /// The type at `at` of a constant, which is none a constant can have.
    ConstantType { at: Span },
    /// The part at `at` of a constant's value, which is not known at compile time; `interpolation`
    /// when it is an interpolated string.
    ConstantNotKnown { at: Span, interpolation: bool },
    /// The use at `at`, in the value of the constant `user`, of the constant `name` declared at
    /// `declared`: `itself` when `name` is `user`, else `name` is declared below `user`.
    ConstantOrder {
        name: String,
        user: String,
        at: Span,
        declared: Span,
        itself: bool,
    },
    /// The operation at `at` in a constant's value, which would `panic` at run time.
    ConstantPanics { panic: Panic, at: Span },
    /// The escape `\` and `found`, at `at` in a `literal`, which is none of the escapes.
    UnknownEscape {
        found: char,
        at: Span,
        literal: LiteralKind,
    },
    /// The `\u` escape at `at`, as far as it reaches, which is not 1 to 6 hex digits in braces.
    MalformedUnicodeEscape { at: Span },
    /// The `\u{...}` escape `escape`, as written, at `at`, whose value is not a Unicode scalar
    /// value.
    NotScalarValue { escape: String, at: Span },
    /// The `\x` escape at `at`, which is not two ASCII hex digits.
    MalformedByteEscape { at: Span },
    /// A non-ASCII character at `at` inside a byte literal or byte string literal.
    NonAsciiInByteLiteral { at: Span, raw: bool },
    /// The `char` or byte literal at `at`, which holds no unit or more than one; `string` when
    /// its text can be rewritten as a double-quoted literal without changing its quotes.
    NotOneCodePoint { at: Span, string: bool, byte: bool },
    /// The literal of `kind` that starts at `at` and stops at a line break or the end of the file;
    /// `interpolation` when an interpolation's `{` is open there; `end_of_file` when the end of
    /// the file, not a line break, stopped it.
    LiteralNotClosed {
        kind: LiteralKind,
        at: Span,
        interpolation: bool,
        end_of_file: bool,
    },
    /// A multiline string delimiter placed where it is not allowed (`E0200`).
    MultilineStringDelimiter {
        form: MultilineDelimiterForm,
        at: Span,
    },
    /// A non-blank line inside a multiline string that lacks the closing indentation (`E0201`).
    MultilineStringIndent { at: Span, closing: Span },
    /// Arithmetic on the `char` at `at`.
    ArithmeticOnChar { at: Span },
    /// The `}` at `at` in the text of a string literal, which no interpolation opened.
    BraceInString { at: Span },
    /// The interpolation at `at`, its braces included, which holds only spaces.
    EmptyInterpolation { at: Span },
    /// The `//` at `at`, inside an interpolation.
    CommentInInterpolation { at: Span },
    /// The printed or interpolated optional or result at `at`. An optional may print `None`, and
    /// a result prints `Ok(...)` or `Err(...)`. `value` is its path as written, when it has one.
    PrintsOptional {
        value: Option<String>,
        at: Span,
        result: bool,
        pass_up: bool,
    },
    /// The write at `at` to the local declared at `copy`, a copy of the place `place`, which
    /// nothing reads; `help` names what the root of the place allows. A `place` that spans lines
    /// or holds a comment is `None`, and the diagnostic names only the `root`.
    WriteToCopy {
        place: Option<String>,
        root: String,
        at: Span,
        copy: Span,
        help: String,
    },
    /// The `todo` at `at`, which panics when it runs.
    TodoLeft { at: Span },
    /// A `todo` written as Rust's `todo!` or as `todo()`: `at` is the first extra token, and
    /// `delete` is the text whose removal leaves bare `todo` or `todo(message)`; unless `safe`, the
    /// removal joins `todo` to the word after it.
    TodoForm { at: Span, delete: Span, safe: bool },
    /// The conversion to `to` at `at`, in a constant's value, which can fail; `fix` is the
    /// literal that replaces it, when the value is known and a literal shows it plainly.
    ConversionInConstant {
        to: String,
        at: Span,
        fix: Option<TypedLiteral>,
    },
    /// The expression statement, or branch or body tail, at `at`, whose value of type `ty` nothing
    /// uses. `arm` when it is a `match` arm's whole body, which takes no statement outside a block.
    /// `sites` are the values the fix drops, `at` among them, each with its own `arm`: those of
    /// the whole statement, since a branch with no value beside one with a value is an error.
    /// Empty when the statement has too many values for one fix to list; then there is no fix.
    /// `lazy` is `Some((method, unit_item))` when the call resolves to a prelude lazy iterator
    /// method; `unit_item` is whether its `Item` type is `unit`.
    UnusedValue {
        ty: String,
        at: Span,
        arm: bool,
        sites: Vec<(Span, bool)>,
        lazy: Option<(&'static str, bool)>,
    },
    /// The built-in type or class `name`, at `at`, read as a value. A type alias `name` that
    /// names the type `alias` is read as one that has none: it has no constructor.
    TypeAsValue {
        name: String,
        at: Span,
        alias: Option<String>,
    },
    /// The interface `name`, at `at`, read as a value.
    InterfaceAsValue { name: String, at: Span },
    /// The type parameter or associated type `name`, at `at`, read as a value. `what` says which.
    ParamAsValue {
        name: String,
        what: &'static str,
        at: Span,
    },
    /// The enum `name`, at `at`, called as a function. `variant` is the first variant of the
    /// enum, written with the enum, for the help.
    EnumAsValue {
        name: String,
        variant: Option<String>,
        at: Span,
    },
    /// The function `name`, at `at`, read as a value. `takes_arguments` when it has parameters.
    FunctionAsValue {
        name: String,
        at: Span,
        takes_arguments: bool,
    },
    /// The member of `math`, `Math` or `f64`, written at `written`, which is not how Sisu writes
    /// math: a method or constant of another language, or `f64.max(a, b)` for `a.max(b)`; `fix`
    /// is the form Sisu uses, when it surely checks.
    MathIdiom { written: Span, fix: Option<MathFix> },
    /// The `**` at `at`, which Sisu has no operator for; `fix` is the `pow` call that may mean it.
    PowerOperator { at: Span, fix: Option<PowerFix> },
    /// The format spec at `at`, its `:` included, which the grammar `#` or
    /// `[<^>][width][.precision]` does not hold: it is empty, an alignment alone, or has a `.`
    /// without digits.
    MalformedFormatSpec { at: Span },
    /// The format spec at `at`, its `:` included, which asks for more than `#`, or alignment,
    /// width and precision: a leading `0`, a sign, a type, a fill, a space or a nested `{`. `form`
    /// says which of these forms it is.
    UnsupportedFormatSpec { at: Span, form: SpecForm },
    /// The format spec at `at`, its `:` included, whose width, when `width`, or else precision is
    /// above its limit.
    FormatSpecLimit { at: Span, width: bool },
    /// The precision of the spec at `at` on a part of type `ty`, which is not `f64`; `help` says
    /// what can take the precision, when something can.
    PrecisionNeedsF64 {
        ty: String,
        at: Span,
        help: Option<PrecisionHelp>,
    },
    /// The variant at `at`, which follows the method whose `fn` is at `first_method`.
    VariantAfterMethod { at: Span, first_method: Span },
    /// The variant at `at`, which starts with no upper-case letter; `fix` says what capitalizing
    /// it gives.
    VariantCase { fix: VariantFix, at: Span },
    /// A payload of the variant `variant` that labels some fields and not others; `at` is the
    /// first field labeled differently from the first.
    MixedLabels { variant: String, at: Span },
    /// The enum `name`, at `at`, which declares no variant.
    EmptyEnum { name: String, at: Span },
    /// A local, parameter or binding at `at` named `name`, which names an enum, or an optional
    /// type through an alias.
    EnumNamedLocal {
        name: String,
        at: Span,
        /// Whether `name` is an alias of an optional type, which no local can be named like either.
        optional: bool,
    },
    /// The variant `name`, at `at`, written without its enum where no item or binding takes the
    /// name; `enums` are the enums that have such a variant, in declaration order. `labelled`
    /// are those of `enums` whose name is an open loop label that `at` would follow as the
    /// start of an unlabeled `break`'s value: they get no fix. `in_constant` is whether `at`
    /// sits inside a constant initializer.
    BareVariant {
        name: String,
        enums: Vec<String>,
        labelled: Vec<String>,
        in_constant: bool,
        at: Span,
    },
    /// The variant `name`, at `at`, which the enum `enum_name` does not have; `suggestion` is its
    /// closest variant.
    UnknownVariant {
        enum_name: String,
        name: String,
        at: Span,
        suggestion: Option<Suggestion>,
    },
    /// The variant `path` (`State.Idle`) built the wrong way. With `payload` it has one and is not
    /// called, and `at` is the variant's name. Without, it holds nothing and is called, and `at`
    /// is the parentheses with what they hold; `held` says whether they hold anything.
    VariantForm {
        path: String,
        payload: bool,
        held: bool,
        at: Span,
    },
    /// The member `name`, at `at`, of the type `type_name`, used as the other kind of member: a
    /// `method` named through its struct or enum, or else a variant called on a value. A method
    /// that a call names through its type has `receiver` when the first argument is a value of the
    /// type: the argument and whether the method call takes the other arguments. The fix calls
    /// the method on that value.
    MemberKind {
        name: String,
        type_name: String,
        method: bool,
        at: Span,
        receiver: Option<TypeReceiver>,
    },
    /// The field at `at`, read or assigned on a value of the enum `enum_name`.
    EnumField { enum_name: String, at: Span },
    /// An idiom of another language for an enum or `match`, at `at`.
    MatchIdiom { form: MatchIdiomForm, at: Span },
    /// A pattern written another language's way, from `at`.
    PatternForm { form: ForeignPattern, at: Span },
    /// The scrutinee at `at`, of type `ty`, which `match` cannot take.
    CannotMatch { ty: String, at: Span },
    /// The upper-case name `name`, at `at`, in a pattern where no enum is expected. `lower` is the
    /// name with its first letter in lower case, and what that spells: a binding, which the fix
    /// writes, or a keyword or a reserved word, which no binding can be.
    NotVariantHere {
        name: String,
        lower: LowerName,
        at: Span,
    },
    /// The constant `name`, at `at`, written as a pattern. `guard` is the guard the help shows:
    /// a name and the guard that compares it with the constant, `n if n == LIMIT`, or in words
    /// in an arm with `|`; only in a `match` arm, and not for a range bound, where `n == LIMIT`
    /// would change what the range means.
    ConstantInPattern {
        name: String,
        at: Span,
        guard: Option<GuardHelp>,
    },
    /// The pattern at `at`, neither a name nor `_`, at a position of type `ty`, which takes only
    /// those.
    OnlyNamePosition { ty: String, at: Span },
    /// The pattern at `at` for `variant`, which has `fields` fields, with `found` sub-patterns.
    SubpatternCount {
        variant: String,
        fields: usize,
        found: usize,
        at: Span,
    },
    /// The name `name`, at `at`, bound again in one pattern; `first` is its first binding.
    /// `guard` is the guard the help shows, in a `match` arm.
    BoundTwice {
        name: String,
        at: Span,
        first: Span,
        guard: Option<GuardHelp>,
    },
    /// The pattern at `at`, `found` as written (`Shape.Circle`, `None`), at a position of type
    /// `want`.
    PatternMismatch {
        want: String,
        found: String,
        at: Span,
    },
    /// The `match` whose keyword is at `at`, which does not cover `missing` (up to
    /// `CYCLE_SHOWN + 1` patterns, plus `more` additional omitted variants). `partly` is the first
    /// arm with `missing`'s first variant at the top: its span, its pattern and its payload.
    /// `guarded` is whether a guarded arm may not match it. `gap` is whether it is a gap in an
    /// integer, `char` or `string` type, which only `_ =>` closes. The fix writes an arm for each
    /// entry in `missing`, indented by `indent`, in place of `insert`: an empty span, or the space
    /// between the last arm and a `}` on its line. `insert` is `None`, and the report has no fix,
    /// when the last arm ends in an open range: a line break after it does not end the arm. The
    /// arm is `_ =>` when `gap`, or when `missing` is `["_"]`, an empty `match`: neither has a
    /// pattern of its own. `close` is the indentation of that `}`, which the fix moves to a line of
    /// its own.
    NonExhaustive {
        missing: Vec<String>,
        more: usize,
        partly: Option<(Span, String, String)>,
        guarded: bool,
        gap: bool,
        at: Span,
        insert: Option<Span>,
        indent: String,
        close: Option<String>,
    },
    /// The arm whose pattern is at `at`, or the alternative at `at` when `alternative`, which no
    /// value reaches; `covered_by` is the arm that takes all its values, when one does.
    /// `remove` is the text that the fix deletes: the arm's line, or, when the `match`'s `}` ends
    /// that line, from the line break before the arm through its body; for an alternative, the
    /// alternative and the `|` that joins it to the one before it, or after it when it is first.
    /// It is one span, or, for an alternative inside brackets, the parts of that span between its
    /// comments, so that each comment stays.
    UnreachableArm {
        at: Span,
        alternative: bool,
        covered_by: Option<Span>,
        remove: Vec<Span>,
    },
    /// A `;` at `at` that separates nothing. `space` when it touches a token on each side, so
    /// that removing it would join them.
    RedundantSemicolon {
        at: Span,
        /// What the fix removes: the `;`, and the blanks after it at the start of a line. `None`
        /// means no fix.
        remove: Option<Span>,
        space: bool,
    },
    /// The pattern at `at` of `keyword`, which every value of its enum matches. `plain` says what
    /// a plain `let` does for it.
    AlwaysMatches {
        keyword: Unwrap,
        at: Span,
        plain: Plain,
    },
    /// A range written another language's way, reported at `at`: its operator, or the first
    /// negative bound of a colon slice that has one.
    ForeignRange { form: ForeignRange, at: Span },
    /// A literal negative array index at `at`. `base` is the quoted side-effect-free array place,
    /// and `offset` is the positive offset from `len()` when it fits in `i64`.
    NegativeIndex {
        at: Span,
        base: Option<String>,
        offset: Option<u64>,
    },
    /// The range pattern at `at`, which has one bound or none (`..` alone). `start` and `end` are
    /// the bounds as written, and `None` for each one that is missing; `inclusive` is whether the
    /// operator is `..=`.
    RangeBoundMissing {
        start: Option<String>,
        inclusive: bool,
        end: Option<String>,
        at: Span,
    },
    /// A line of an arm list, from `at`, its first token, that starts with `|`, `=>` or a
    /// guard's `if`, and so continues the arm above. `join` is the space from the end of the
    /// line above to `at`, which the fix replaces with one space; `None` when a comment lies in
    /// it.
    ArmSplit { at: Span, join: Option<Span> },
    /// The interpolation at `at` in a string pattern.
    InterpolatedPattern { at: Span },
    /// The range pattern at `at`, which `form` says is wrong.
    BadRange { form: BadRange, at: Span },
    /// The alternative at `at`, which does not bind `name`, though another alternative of the
    /// same `|` does.
    AlternativeBindings { name: String, at: Span },
    /// The value at `at` of a `break` whose target, a loop of keyword `keyword` (`for`, `while`
    /// or `while let`) at `loop_at`, has no value.
    BreakValueNotLoop {
        keyword: &'static str,
        at: Span,
        loop_at: Span,
    },
    /// The loop label `name` at `at`, after `break` or `continue`, declared at `declared`, which
    /// `form` says reads as more than a loop label.
    LabelClash {
        name: String,
        at: Span,
        declared: Span,
        form: ClashForm,
    },
    /// The loop label `name` at `at`, which the enclosing loop whose loop label is at `outer`
    /// already takes.
    LabelReused { name: String, at: Span, outer: Span },
    /// The name `name` at `at` after `keyword` (`break` or `continue`), which names no open loop
    /// label; `suggestion` is the open loop label closest to it, which a `break` always has.
    MissingLabel {
        name: String,
        keyword: &'static str,
        at: Span,
        suggestion: Option<String>,
        /// The start of the `break` whose label fix must wrap the jump in parentheses, as the
        /// jump ends a head.
        wrap: Option<usize>,
    },
    /// The loop label `name:` at `at`, before the token at `next`, which starts no loop.
    LabelNotOnLoop { at: Span, next: Span },
    /// The `_:` at `at` before a loop; `remove` runs from it to the loop's keyword.
    UnnamedLabel { at: Span, remove: Span },
    /// The loop label `name` at `at`, which no jump names; `remove` runs from it to its loop's
    /// keyword.
    UnusedLabel {
        name: String,
        at: Span,
        remove: Span,
    },
    /// The `while` at `at`, from the keyword through its condition `true`, parentheses included;
    /// `fix` is `loop` in its place, unless a jump or loop label in the loop failed (a `break`
    /// with a value, E0141, for one), as the rewrite could remove that error.
    WhileTrue { at: Span, fix: bool },
    /// The function or method `name`, whose name in its declaration is at `at`, which calls
    /// itself on every path; `calls` are the self-calls that end a path, in source order.
    UnconditionalRecursion {
        kind: Definition,
        name: String,
        at: Span,
        calls: Vec<Span>,
    },
    /// The `while` condition at `at`, which nothing in the loop changes; `names` are the locals
    /// it reads and `lets` the `let` bindings among them, both in source order.
    UnchangedLoopCondition {
        at: Span,
        names: Vec<String>,
        lets: Vec<String>,
    },
    /// The function, method, class, enum or constant `name` (its `kind`), whose name in its
    /// declaration is at `at`, which no live code uses; `uses` are up to three uses in dead code,
    /// each with the kind and name of its dead user. `named` is, for a struct or an enum, the
    /// first place outside its declaration where a type names it.
    UnusedItem {
        kind: Definition,
        name: String,
        at: Span,
        named: Option<Span>,
        uses: Vec<(Span, UsedBy, String)>,
    },
    /// The `extend` block of the type written `name`, whose header is at `at`, which no live code
    /// uses, while live code builds its type; `uses` are as `UnusedItem`'s.
    UnusedBlock {
        name: String,
        at: Span,
        uses: Vec<(Span, UsedBy, String)>,
    },
    /// The field or variant `name` (its `kind`), whose name in its declaration is at `at`, which
    /// no live code reads or builds; `uses` are as `UnusedItem`'s. `shown` is the `dbg` or
    /// `assert` call that shows a field, which is not a read.
    UnusedMember {
        kind: Definition,
        name: String,
        at: Span,
        shown: Option<(Span, ShownBy)>,
        uses: Vec<(Span, UsedBy, String)>,
    },
    /// The local `name`, or the parameter when `param`, declared at `at`, which nothing reads;
    /// `fix` holds, for a `for` or pattern name, each place that binds it, which `_` can replace.
    UnusedVariable {
        param: bool,
        name: String,
        at: Span,
        fix: Vec<Span>,
    },
    /// The comparison at `at`, `!=` when `negated`, one side of which is `{ty}.nan`, which no
    /// number equals; `fix` is its `is_nan` test, when the other side is a `{ty}`.
    NanComparison {
        ty: &'static str,
        at: Span,
        negated: bool,
        fix: Option<NanFix>,
    },
    /// Type arguments that `name` does not take as written; `form` says how.
    TypeArguments {
        name: String,
        at: Span,
        form: ArgumentsForm,
    },
    /// The type argument at `at`, `ty`, which no parameter may take: `unit` or `never`.
    TypeArgument { ty: String, at: Span },
    /// The operator `op` on the operand at `at`, whose type `ty` names a type parameter, which
    /// has no operators.
    ParamLacks {
        ty: String,
        op: String,
        at: Span,
        /// The bound that gives the operator, when the type parameter that lacks it is in scope.
        add: Option<AddBound>,
    },
    /// The generic declaration `name`, which instantiates itself without end: `instance`, at
    /// `at`, gives a growing type argument, and `through` holds each other instantiation on the
    /// way back to `name`, as written, at its site.
    InstantiationCycle {
        name: String,
        at: Span,
        instance: Spelled,
        through: Vec<(Span, Hop)>,
        /// The interface whose hub the cycle passes, and how the program spells the call through
        /// it: a call through it counts as reaching every conformance to it.
        reach: Option<(String, Spelled)>,
        /// The associated type, as written, whose choices the cycle passes: the check counts it as
        /// every choice that it cannot show to be impossible.
        choice: Option<String>,
        /// The type, as written, whose argument grows in the operand of a step that the program
        /// writes, before the edge out of a hub, and the type of the operand that holds it when
        /// that is another type.
        grows: Option<(String, Option<String>)>,
    },
    /// The check of `interface` for the type `root`, which stopped after `limit` nested types:
    /// the class or enum `holder`, named at `at`, is the one that the check was too deep for.
    ConformanceTooDeep {
        interface: String,
        root: String,
        limit: usize,
        holder: String,
        at: Span,
    },
}

/// What an instantiation on a cycle does, as a note at its site says.
pub(crate) enum Hop {
    /// It instantiates `instance`, as written.
    Instantiates(String),
    /// It calls through `interface`, which may run `method`, the one the cycle takes. `by` is the
    /// spelling in the program, when it is not a call of the method.
    Calls {
        by: Option<Spelled>,
        method: String,
        interface: String,
    },
}

/// An instantiation on a cycle, as the program spells it.
#[derive(Clone)]
pub(crate) enum Spelled {
    /// A function, a method or a type, or a call of a method of an interface, as written.
    Instance(String),
    /// A call of a function or a method of the prelude, by its own name.
    Prelude(String),
    /// An operator or a built-in function that calls through a language interface: `==`, `<`,
    /// `print` or `dbg`.
    Operator(String),
    /// A part of an interpolation, which calls through `Display`.
    Interpolation,
    /// The conversion of a value to the `any` type named, which calls through the interfaces of
    /// its table.
    Conversion(String),
    /// The generated `==` (or `to_string`, when `display`) of the enum `enum_name`, which uses a
    /// payload of type `operand`.
    Generated {
        display: bool,
        enum_name: String,
        operand: String,
    },
}

impl Spelled {
    /// The text of a label at the place of the instantiation.
    fn label(&self) -> String {
        match self {
            Spelled::Generated {
                display, operand, ..
            } => {
                let verb = if *display { "shows" } else { "compares" };
                format!("{} {verb} `{operand}` here", self.subject())
            }
            _ => format!("{} here", self.subject()),
        }
    }

    /// What the program spells at the place, as the subject of a sentence.
    fn subject(&self) -> String {
        match self {
            Spelled::Instance(name) | Spelled::Prelude(name) => format!("`{name}`"),
            Spelled::Operator(op) => format!("`{op}`"),
            Spelled::Interpolation => "the interpolation".to_string(),
            Spelled::Conversion(any) => format!("the conversion to `{any}`"),
            Spelled::Generated {
                display, enum_name, ..
            } => {
                let method = if *display { "to_string" } else { "==" };
                format!("the `{method}` of `{enum_name}`")
            }
        }
    }

    /// The help that says what the spelling is, when it is not a call of the method.
    fn call_through(&self, interface: &str) -> Option<String> {
        match self {
            Spelled::Operator(op) => Some(format!("`{op}` is a call through `{interface}`, and ")),
            Spelled::Interpolation => Some(format!(
                "an interpolation is a call through `{interface}`, and "
            )),
            Spelled::Prelude(name) => {
                Some(format!("`{name}` is a call through `{interface}`, and "))
            }
            Spelled::Conversion(any) => Some(format!(
                "the conversion to `{any}` is a call through `{interface}`, and "
            )),
            Spelled::Instance(_) | Spelled::Generated { .. } => None,
        }
    }
}

/// The receiver of a method that a call writes as a function.
pub(crate) enum MethodReceiver {
    /// The first argument. `safe` is whether the method call checks.
    Argument {
        argument: ReceiverArgument,
        safe: bool,
    },
    /// The first argument, an optional whose payload has the method. `value` is its path as
    /// written, when it has one, and `takes` is whether the method takes the other arguments.
    /// The fix is never safe: `?.` skips the call on `None`.
    Optional {
        argument: ReceiverArgument,
        value: Option<String>,
        takes: bool,
    },
    /// The `self` of the method that holds the call, which has the method. `safe` is whether
    /// the method call checks.
    SelfValue { safe: bool },
}

/// A first argument that becomes the receiver of the method call. `head` and `gap` are the text
/// that the fix deletes, as the parts between its comments (`Source::removal_parts`), so that each
/// comment stays.
pub(crate) struct ReceiverArgument {
    /// The text from the callee to the receiver.
    pub(crate) head: Vec<Span>,
    /// The text from the receiver to the next argument, if any, else the empty span at the end of
    /// the receiver.
    pub(crate) gap: Vec<Span>,
    /// Whether the receiver needs parentheses to take a `.name(...)`: it is no postfix
    /// expression, or a comment comes before it.
    pub(crate) wrap: bool,
}

impl ReceiverArgument {
    /// The edits that move the receiver before the method name. `access` replaces the first part
    /// of the gap: it ends with the `(` of the method call.
    fn edits(&self, access: &str) -> Vec<Edit> {
        let (open, close) = if self.wrap { ("(", ")") } else { ("", "") };
        let mut edits = part_edits(&self.head, open);
        edits.extend(part_edits(&self.gap, &format!("{close}{access}")));
        edits
    }
}

/// The first argument of a call through a type, which becomes the receiver of the method call.
/// `takes` is whether the method call takes the other arguments. `safe` is whether the fixed
/// program checks: the method call takes them and its result meets the context of the call.
pub(crate) struct TypeReceiver {
    pub(crate) argument: ReceiverArgument,
    pub(crate) takes: bool,
    pub(crate) safe: bool,
}

/// The message of the fix that calls the method `name` on the first argument of a call written as
/// a function. `takes` is whether the method call takes the other arguments: when it does not,
/// the message says that they need a fix.
fn method_form_message(name: &str, takes: bool) -> String {
    if takes {
        format!("call `{name}` as a method")
    } else {
        format!("try calling `{name}` as a method, then fix its arguments")
    }
}

/// The label at a function that returns `unit`: at its name when it declares no return type,
/// or at `written`, the return type that it writes.
fn declares(name: &str, written: Option<&str>) -> String {
    match written {
        Some(written) => format!("`{name}` declares `-> {written}`"),
        None => format!("`{name}` declares no return type"),
    }
}

/// How written type arguments do not fit what they follow.
pub(crate) enum ArgumentsForm {
    /// A generic declaration that takes `want` of them, with `found`.
    Count { want: usize, found: usize },
    /// A generic declaration, with none, whose parameters are `params`.
    Missing { params: Vec<String> },
    /// A declaration that takes none. The fix deletes the list, the diagnostic's span; it is
    /// unsafe when the list holds a comment.
    NotGeneric { safe: bool },
    /// A value, which is not generic. `compare`, when the list is followed by `(`, is the text
    /// the list starts with, the value through the first argument, which a comparison would put
    /// in parentheses; before a `.` it was no comparison.
    Value { compare: Option<String> },
    /// A variant of a generic enum, which takes its enum's: `instead` writes them on the enum.
    Variant { instead: Option<String> },
}

/// A function that declares no return type, with a `return` that has a value.
pub(crate) struct NoReturn {
    /// Its own name, and where it is written.
    pub(crate) name: String,
    pub(crate) at: Span,
    /// Where it writes its return type, and that type as written, when it writes one.
    pub(crate) written: Option<(Span, String)>,
    /// The offset of the `{` of its body, and the type of the value: a fix adds `-> type` there,
    /// or replaces the written type with it.
    pub(crate) add: Option<(usize, String)>,
}
/// What made a tree pass the nesting limit.
pub(crate) enum NestingForm {
    /// Nested expressions, blocks, patterns or types.
    Tree,
    /// A chain of operators, calls, fields or indexes, such as `a + b + c`, or of prefix
    /// operators: each link is one level, and the links are more than half the levels.
    Chain,
    /// A chain of `else if`: each one is one level, and they are more than half the levels.
    ElseIf,
    /// A use of a type alias: the text is the type as written, which names more than the limit,
    /// and the tree's token is where it is written.
    Alias(String),
}

/// Why `main`'s signature is wrong.
pub(crate) enum MainForm {
    /// It takes something but nothing or one `[string]`, or returns a value other than `unit` or
    /// `unit | E`.
    Signature { ret_wrong: bool },
    /// It takes type parameters. The fix deletes `remove`, the list, when nothing else in
    /// `main` names them.
    TypeParams { remove: Option<Span> },
}

/// How a loop label at a jump also reads as something else.
pub(crate) enum ClashForm {
    /// A name in scope of the same spelling, a `kind` declared at `declared` when it has a span.
    Name {
        kind: ClashKind,
        declared: Option<Span>,
    },
    /// A token at `next` that can only continue an expression.
    Operator { next: Span },
    /// A `(` at `bracket` that touches the loop label; `text` runs from it through its `)`.
    Call { bracket: Span, text: String },
    /// A `[` at `bracket` that touches the loop label; `text` runs from it through its `]`.
    Index { bracket: Span, text: String },
}

/// What a name that a loop label clashes with is.
#[derive(Clone, Copy)]
pub(crate) enum ClashKind {
    Binding,
    Function,
    Constant,
    Struct,
    Enum,
    Interface,
    Alias,
    BuiltInType,
}

impl ClashKind {
    fn word(self) -> &'static str {
        match self {
            ClashKind::Binding => "binding",
            ClashKind::Function => "function",
            ClashKind::Constant => "constant",
            ClashKind::Struct => "struct",
            ClashKind::Enum => "enum",
            ClashKind::Interface => "interface",
            ClashKind::Alias => "type alias",
            ClashKind::BuiltInType => "built-in type",
        }
    }
}

/// The other side of a comparison with `f64.nan`, at `other`, and whether it needs parentheses to
/// take `.is_nan()`.
#[derive(Clone, Copy)]
pub(crate) struct NanFix {
    pub(crate) other: Span,
    pub(crate) wrap: bool,
}

/// What replaces or explains a `math` idiom written at `written`.
pub(crate) enum MathFix {
    /// The constant `f64.<name>`.
    Constant { name: &'static str },
    /// The method call `receiver.<name>(next...)`, shown as plain help text.
    Method { form: String },
}

/// The operands of a `**`, which `left.pow(right)` replaces.
#[derive(Clone, Copy)]
pub(crate) struct PowerFix {
    pub(crate) left: Span,
    pub(crate) right: Span,
}

/// A literal that replaces the conversion `call`, the whole value of a constant: `literal` is
/// its text, and `annotate`, when the constant declares no type, inserts `: <type>` at an offset.
pub(crate) struct TypedLiteral {
    pub(crate) call: Span,
    pub(crate) literal: String,
    pub(crate) annotate: Option<(usize, String)>,
}

/// The variant `path` (`Expr.Num`) whose payload declares no labels, and the spans of each
/// `label: ` of a call of it, which its fix deletes: two spans where a comment lies before the `:`.
pub(crate) struct VariantLabels {
    pub(crate) path: String,
    pub(crate) labels: Vec<Span>,
}

/// What a literal is the literal of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LiteralKind {
    Char,
    String,
    RawString,
    MultilineString,
    RawMultilineString,
    Byte,
    ByteStr,
    RawByteStr,
}

/// Which multiline string delimiter rule failed (`E0200`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MultilineDelimiterForm {
    Opening,
    Closing,
    Interpolation,
    ByteString,
}

/// A run-time panic that folding a constant meets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Panic {
    Overflow,
    DivisionByZero,
}

impl Panic {
    /// The run-time panic's message, which codegen also uses.
    pub(crate) fn message(self) -> &'static str {
        match self {
            Panic::Overflow => "integer overflow",
            Panic::DivisionByZero => "division by zero",
        }
    }
}

/// A literal that takes its type from its position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Literal {
    None,
    EmptyArray,
}

/// The statement or expression that unwraps an optional.
#[derive(Clone, Copy)]
pub(crate) enum Unwrap {
    IfLet,
    WhileLet,
    LetElse,
    /// A `let` with a pattern and no `else`.
    Let,
    /// An `is` pattern expression.
    Is,
    /// A multi-clause `let`-chain in `if` or `while` where every clause always matches.
    LetChain {
        is_while: bool,
    },
}

impl Unwrap {
    pub(crate) fn word(self) -> &'static str {
        match self {
            Unwrap::IfLet | Unwrap::LetChain { is_while: false } => "if let",
            Unwrap::WhileLet | Unwrap::LetChain { is_while: true } => "while let",
            Unwrap::LetElse => "let ... else",
            Unwrap::Let => "let",
            Unwrap::Is => "is",
        }
    }
}

/// What a plain `let` does for an always-matching pattern (E0131), or the result form.
#[derive(Clone)]
pub(crate) enum Plain {
    /// The pattern takes the value apart: only a `match` does that.
    No,
    /// A name or `_` of an `if let`: a plain `let` is the fix, with no edit.
    Let,
    /// A name or `_` of a `let ... else`: the fix removes `span`, the text from the end of the
    /// value through the `}` of the `else` block. `safe` when it removes no other diagnostic.
    RemoveElse { span: Span, safe: bool },
    /// A short pattern on a result: binds the whole `ty`, whose operand is at `operand`. `name`
    /// is the pattern as written. `optional` is true when the success type is `U?`. `mutable` is
    /// true for `let mut name = r else { ... }`. `pass_up` holds the operand followed by `?` when
    /// `?` would type-check there.
    Result {
        ty: String,
        operand: Span,
        name: String,
        optional: bool,
        mutable: bool,
        pass_up: Option<String>,
    },
}

/// `items` joined with `, ` and `last` before the last one: "`a`", "`a` and `b`", "`a`, `b` and
/// `c`".
fn join_items(items: &[String], last: &str) -> String {
    let (end, rest) = items
        .split_last()
        .expect("a list should hold at least one item");
    if rest.is_empty() {
        return end.clone();
    }
    format!("{} {last} {end}", rest.join(", "))
}

/// `names` in backticks, with `last` before the last one: "`a`", "`a` or `b`", "`a`, `b` or `c`".
fn listed(names: &[String], last: &str) -> String {
    let quoted: Vec<String> = names.iter().map(|name| format!("`{name}`")).collect();
    join_items(&quoted, last)
}

/// The most entries of a cycle that a diagnostic shows. A cycle of one more entry shows all, as
/// "and 1 more" is no shorter than the entry.
const CYCLE_SHOWN: usize = 5;

/// How many of `total` entries to show and how many to leave out: all of them when `total <=
/// CYCLE_SHOWN + 1`, else `CYCLE_SHOWN` and the rest.
pub(crate) fn cap_shown(total: usize) -> (usize, usize) {
    if total <= CYCLE_SHOWN + 1 {
        (total, 0)
    } else {
        (CYCLE_SHOWN, total - CYCLE_SHOWN)
    }
}

/// The first `CYCLE_SHOWN` of the entries of a cycle and the number left out, when the cycle is
/// longer than `CYCLE_SHOWN + 1`; else all of them and none.
fn cycle_shown<T>(entries: &[T]) -> (&[T], usize) {
    let (take, more) = cap_shown(entries.len());
    (&entries[..take], more)
}

/// Formats `shown` in backticks, with `"and {more} more"` when `more > 0`.
fn listed_capped(shown: &[String], more: usize) -> String {
    if more == 0 {
        return listed(shown, "and");
    }
    let shown: Vec<_> = shown.iter().map(|name| format!("`{name}`")).collect();
    format!("{} and {more} more", shown.join(", "))
}

/// The names of a cycle in backticks, as `listed` with "and" gives them, cut as `cycle_shown`
/// does: "`a`, `b`, `c`, `d`, `e` and 3 more".
fn cycle_listed(names: &[String]) -> String {
    let (shown, more) = cycle_shown(names);
    listed_capped(shown, more)
}

/// `n` with a comma before each group of three digits: `100000` is `100,000`.
fn thousands(n: usize) -> String {
    let digits = n.to_string();
    let first = digits.len() % 3;
    let groups = (first..digits.len()).step_by(3);
    let mut out = digits[..first].to_string();
    for at in groups {
        if !out.is_empty() {
            out.push(',');
        }
        out.push_str(&digits[at..at + 3]);
    }
    out
}

/// Which monomorphization bound E0163 reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InstanceLimit {
    Instances,
    ArrayTypes,
    Expansion,
}

/// `n` instances, with the singular for 1: `1 instance`, `2 instances`.
fn instances(n: usize) -> String {
    let noun = if n == 1 { "instance" } else { "instances" };
    format!("{} {noun}", thousands(n))
}

/// `n` array types, with the singular for 1: `1 array type`, `2 array types`.
fn array_types(n: usize) -> String {
    let noun = if n == 1 { "array type" } else { "array types" };
    format!("{} {noun}", thousands(n))
}

/// `n` units, with the singular for 1: `1 unit`, `2 units`.
fn units(n: usize) -> String {
    let noun = if n == 1 { "unit" } else { "units" };
    format!("{} {noun}", thousands(n))
}

/// What a name is defined as.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Definition {
    Function,
    Struct,
    Field,
    Method,
    Binding,
    Type,
    Constant,
    Enum,
    Variant,
    LoopLabel,
    Interface,
    Alias,
}

impl Definition {
    /// The indefinite article before `word`.
    fn article(self) -> &'static str {
        match self {
            Definition::Enum | Definition::Interface => "an",
            _ => "a",
        }
    }

    fn word(self) -> &'static str {
        match self {
            Definition::Function => "function",
            Definition::Struct => "struct",
            Definition::Field => "field",
            Definition::Method => "method",
            Definition::Binding => "binding",
            Definition::Type => "type",
            Definition::Constant => "constant",
            Definition::Enum => "enum",
            Definition::Variant => "variant",
            Definition::LoopLabel => "loop label",
            Definition::Interface => "interface",
            Definition::Alias => "type alias",
        }
    }

    /// The verb of "is never ..." for an unused item or member of this kind.
    fn unused_verb(self) -> &'static str {
        match self {
            Definition::Function | Definition::Method => "called",
            Definition::Struct | Definition::Enum | Definition::Variant => "built",
            Definition::Field => "read",
            Definition::Constant
            | Definition::Binding
            | Definition::Type
            | Definition::LoopLabel
            | Definition::Interface
            | Definition::Alias => "used",
        }
    }
}

/// The construct that shows a field without reading it, for the `W0013` secondary label.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ShownBy {
    Dbg,
    Assert,
}

/// The W0012 or W0013 of the item or member `name`, whose name is at `at`. `shown` is the `dbg`
/// or `assert` call that shows it. `named` is the first type that names a struct or an enum.
fn unused_name(
    code: Code,
    kind: Definition,
    name: &str,
    at: Span,
    shown: Option<(Span, ShownBy)>,
    named: Option<Span>,
    uses: Vec<(Span, UsedBy, String)>,
) -> Diagnostic {
    let verb = kind.unused_verb();
    // A variant cannot take a `_` name (E0113).
    let help = if kind == Definition::Variant {
        "delete it".to_string()
    } else if named.is_some() {
        format!(
            "delete it and each type that names it, directly or through an alias, or name it `_{name}` everywhere if it is kept on purpose"
        )
    } else {
        format!("delete it, or name it `_{name}` if it is kept on purpose")
    };
    let d = Diagnostic::coded(
        code,
        at,
        format!("{} `{name}` is never {verb}", kind.word()),
    )
    .with_label(format!("never {verb}"))
    .with_help(help);
    let d = match shown {
        Some((call, ShownBy::Dbg)) => d.with_secondary(
            call,
            format!("`dbg` can show `{name}` here, but `dbg` is not a read"),
        ),
        Some((call, ShownBy::Assert)) => d.with_secondary(
            call,
            format!("`assert` can show `{name}` on failure, but `assert` is not a read"),
        ),
        None => d,
    };
    let d = match named {
        Some(at) => d.with_secondary(at, "named here"),
        None => d,
    };
    cite_uses(d, uses)
}

/// `d` with a secondary label for each of `uses`, a use in dead code.
fn cite_uses(d: Diagnostic, uses: Vec<(Span, UsedBy, String)>) -> Diagnostic {
    uses.into_iter().fold(d, |d, (at, user, name)| {
        d.with_secondary(at, format!("used here, {}", user.described(&name)))
    })
}

/// The dead code that holds a use which a warning cites.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum UsedBy {
    /// A function, a method or a constant.
    Item(Definition),
    /// An `extend` block of a type; `built` is whether live code builds the type.
    Block { built: bool },
}

impl UsedBy {
    /// What the label of a use says of its holder, which is written `name`: `in `f`, which is
    /// never called`.
    fn described(self, name: &str) -> String {
        match self {
            UsedBy::Item(kind) => format!("in `{name}`, which is never {}", kind.unused_verb()),
            UsedBy::Block { built: true } => {
                format!("in the `extend` block of `{name}`, which is never used")
            }
            UsedBy::Block { built: false } => {
                format!("in the `extend` block of `{name}`, whose type is never built")
            }
        }
    }
}

/// What gives more inherited interfaces than the limit.
#[derive(Clone, Copy)]
pub(crate) enum WideKind {
    /// A bound of a type parameter: `T: Shape`.
    Bound,
    /// An interface in the list of a class or an enum, or in an `extend` block: `K: Shape`.
    Conformance,
}

impl WideKind {
    fn noun(self) -> &'static str {
        match self {
            WideKind::Bound => "bound",
            WideKind::Conformance => "conformance",
        }
    }
}

/// What a name is that a bound, a conformance or an inherited interface names, and that is no
/// interface.
#[derive(Clone, Copy)]
pub(crate) enum NotInterface {
    Struct,
    Enum,
    BuiltIn,
    TypeParam,
    Optional,
    Array,
    /// `any I`, an interface value.
    Any,
    /// An associated type, as `T.Item`.
    Assoc,
    /// A function type, as `(i64) -> i64`.
    Function,
}

impl NotInterface {
    /// The kind with its article: `a class`.
    fn named(self) -> &'static str {
        match self {
            NotInterface::Struct => "a struct",
            NotInterface::Enum => "an enum",
            NotInterface::BuiltIn => "a built-in type",
            NotInterface::TypeParam => "a type parameter",
            NotInterface::Optional => "an optional type",
            NotInterface::Array => "an array type",
            NotInterface::Any => "an interface value",
            NotInterface::Assoc => "an associated type",
            NotInterface::Function => "a function type",
        }
    }
}

/// Why a type is unknown.
#[derive(Clone)]
pub(crate) enum UnknownForm {
    /// The name is no type; `suggestion` is a name in scope that it may have meant.
    Name { suggestion: Option<Suggestion> },
    /// The type parameter or associated type `base` has no associated type of the diagnostic's
    /// name. `add` is the bound that gives it one, when one interface declares it.
    NoAssociated { base: String, add: Option<AddBound> },
    /// The body of a type alias writes the associated type of an associated type, as `T.Item.Item`:
    /// `written` is that type and `base` the associated type it is taken from.
    OfAssociatedInAlias { written: String, base: String },
    /// The associated type is written through a class, an enum or another type that is no type
    /// parameter. `own` when the base is `Self` in a conformance, which writes the name alone.
    ConcreteBase { own: bool },
    /// The choice of an associated type names one of its own conformance. `shadows` when a class,
    /// an enum or a built-in type has the name too, and the associated type hides it.
    ChoiceNamesItself { shadows: bool },
    /// The choice of an associated type needs the associated type itself, which the diagnostic's
    /// name gives with its base, as `W<Leaf>.A`: the types the choice names lead back to it.
    ChoiceLoops,
    /// The choice of an associated type leads through more than `CHOICE_DEPTH_LIMIT` other
    /// associated types, one after the other, before it gives a type. The diagnostic's name gives
    /// the associated type that starts the chain.
    ChoiceTooDeep,
    /// The associated type of the type parameter `base` is written in a bound that the bounds of
    /// `base` wait for, so the bounds of `base` are not known yet.
    BoundsLoop { base: String },
}

/// Where the earlier definition of a name is.
#[derive(Clone)]
pub(crate) enum Earlier {
    /// In the source, at `span`, as a `kind`; `owner` is the class of a field or method.
    At {
        span: Span,
        kind: Definition,
        owner: Option<String>,
    },
    /// In the language: a prelude function, such as `print`.
    BuiltIn,
    /// In the prelude's source, which no diagnostic points into.
    Prelude,
}

/// What a mismatch expected.
pub(crate) enum Expected {
    /// One of these types.
    Types(Vec<String>),
    /// Any array, as the outer shape of a type that still names an unbound parameter.
    Array,
    /// Any number type (`-`, `*`, `/`, `%`).
    Number,
    /// Any signed integer or float type (unary `-`).
    SignedNumber,
    /// Any number type or `string` (`+`).
    NumberOrString,
}

impl Expected {
    /// The text of the expectation: the types in backticks, or the shape in words.
    fn text(&self) -> String {
        match self {
            Self::Types(types) => listed(types, "or"),
            Self::Array => "an array".to_string(),
            Self::Number => "a number".to_string(),
            Self::SignedNumber => "a signed integer or float".to_string(),
            Self::NumberOrString => "a number or `string`".to_string(),
        }
    }
}

/// Unwrap help when a mismatch passes an optional `T?` where `T` is expected.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum OptionalUnwrap {
    /// Not an optional-to-payload mismatch.
    None,
    /// Value is a fallible conversion such as `u8(x)` or `i64(s)`.
    Conversion,
    /// Value is an optional `T?` where `T` is expected.
    Plain,
}

/// Callee declaration span and omitted parameters for `E0053`.
pub(crate) struct CalleeSignature {
    /// The callee's header span (in user code, or in the prelude).
    pub(crate) span: Span,
    /// Up to `CYCLE_SHOWN + 1` formatted omitted parameters (`times: i64`, `mut x: i64`).
    pub(crate) missing: Vec<String>,
    /// Count of omitted parameters beyond `missing`.
    pub(crate) omitted: usize,
}

/// Where a mismatch's expected type came from: the fact that the report names.
#[derive(Clone)]
pub(crate) enum MismatchOrigin {
    /// The `string` operand of a `+` that expects a `string` of the other.
    Concat(Span),
    /// The earlier alternative's binding of `name`, at `at`, which gave it the type wanted.
    Alternative { name: String, at: Span },
    /// `function` declares its parameter `param` as `ty`, written at `at`.
    Parameter {
        at: Span,
        function: String,
        param: String,
        ty: String,
    },
    /// `function` returns `ty`, written at `at`.
    Returns {
        at: Span,
        function: String,
        ty: String,
    },
    /// A `let` or a constant declares the type `ty` at `at`.
    Declared { at: Span, ty: String },
    /// The class declares its field `field` as `ty`, written at `at`.
    Field { at: Span, field: String, ty: String },
    /// The payload of `variant` holds `ty`, written at `at`.
    Payload {
        at: Span,
        variant: String,
        ty: String,
    },
    /// The local `name`, declared at `at`, has the type `ty`.
    Assigned { at: Span, name: String, ty: String },
    /// The rule that a condition is a `bool`.
    Condition,
    /// The rule that an index of an array value is an `i64` or a range.
    Index,
    /// The rule that an index of a place is an `i64`.
    PlaceIndex,
    /// The argument at `at` gave the type parameter `param` the type `ty`.
    Inferred { at: Span, param: String, ty: String },
    /// The rule that `!` takes a `bool`, with optional help for an integer operand.
    LogicalNot { help: Option<String> },
    /// `!x is P` on a non-`bool` `x`, with insertion spans for `(` and `)`.
    NegatedIs { open: Span, close: Span },
    /// The rule that a shift amount is an `i64`.
    ShiftAmount,
}

impl MismatchOrigin {
    /// Where the fact points, and its text: no span for a language rule.
    fn text(self, want: &str) -> (Option<Span>, String) {
        match self {
            Self::Concat(operand) => (Some(operand), "`+` joins this `string`".to_string()),
            Self::Alternative { name, at } => (Some(at), format!("`{name}` is {want} here")),
            Self::Parameter {
                at,
                function,
                param,
                ty,
            } => (
                Some(at),
                format!("`{function}` declares `{param}` as `{ty}`"),
            ),
            Self::Returns { at, function, ty } => {
                (Some(at), format!("`{function}` returns `{ty}`"))
            }
            Self::Declared { at, ty } => (Some(at), format!("declared as `{ty}` here")),
            Self::Field { at, field, ty } => (Some(at), format!("`{field}` is declared as `{ty}`")),
            Self::Payload { at, variant, ty } => (Some(at), format!("`{variant}` holds `{ty}`")),
            Self::Assigned { at, name, ty } => (Some(at), format!("`{name}` has the type `{ty}`")),
            Self::Condition => (None, "a condition must be `bool`".to_string()),
            Self::Index => (None, "an index must be `i64` or a range".to_string()),
            Self::PlaceIndex => (None, "an index must be `i64`".to_string()),
            Self::Inferred { at, param, ty } => (
                Some(at),
                format!("this argument gives `{param}` the type `{ty}`"),
            ),
            Self::LogicalNot { .. } | Self::NegatedIs { .. } => {
                (None, "`!` takes a `bool`".to_string())
            }
            Self::ShiftAmount => (None, "a shift amount is an `i64`".to_string()),
        }
    }
}

/// The form of an `UnsupportedFormatSpec`, which sets its message and help.
#[derive(Clone, Copy)]
pub(crate) enum SpecForm {
    /// Any spec that the other forms do not name.
    Plain,
    /// A `#` beside an alignment, a width or a precision, and which of the two limits the rest
    /// of the spec passes, if it does.
    Pretty(Option<SpecLimit>),
    /// `?` alone, which Rust uses for the debug form.
    Debug,
    /// A `?` after a spec that is valid without it, such as `>5?`.
    DebugSpec,
    /// `#?` alone, which Rust uses for the debug form over lines.
    PrettyDebug,
}

/// The limits that a spec passes: a width over 1000, a precision over 30, or both.
#[derive(Clone, Copy)]
pub(crate) enum SpecLimit {
    Width,
    Precision,
    Both,
}

/// Extra help attached to E0040 (`IntegerDoesNotFit`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum IntegerFitHelp {
    /// A literal above `i64::MAX` that fits in `u64`.
    U64Holds,
    /// A prefixed literal in a pattern whose low bits fit a narrow signed type.
    PatternValue(i128),
    /// A prefixed literal in an expression whose low bits fit a narrow signed type.
    Wrapping,
}

/// Which label mistake a conversion call made (E0055).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ConversionLabelKind {
    /// `wrapping:` on a conversion where the target or source is not an integer type.
    WrappingNonInt,
    /// Another label on a conversion between integer types.
    IntOther { to: String, label: String },
    /// A non-`wrapping:` label on any other conversion.
    NonIntOther,
}

/// Help text attached to E0042 (`NegatedU8`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum NegatedHelp {
    /// A negative literal where an unsigned integer type is expected.
    Range,
    /// Unary `-` on `u8`/`u16`/`u32` where none or a holding signed type is expected.
    ConvertSigned {
        operand: String,
        signed: &'static str,
    },
    /// Unary `-` on `u64` where none or `i64` is expected.
    ConvertU64 { operand: String },
    /// No conversion help fits the expected type or deferred context.
    None,
}

/// What helps a precision on a part that is not a float.
#[derive(Clone)]
pub(crate) enum PrecisionHelp {
    /// An integer part, shown as `f64(<part>)` in plain help text.
    Convert(String),
    /// A float optional part, which `??` can give a default: the part and the spec, with its `:`,
    /// as written; the part has parentheses when `??` needs them.
    Default { part: String, spec: String },
}

/// The form of a join, which the headline of its E0032 names.
pub(crate) enum JoinFormName {
    If,
    Match,
    Array,
    Loop,
    Closure,
    Coalesce,
    /// A binary operator, as written: `+`.
    Operator(String),
    Compare,
    /// A compound assignment, as written: `+=`.
    Compound(String),
    /// A call, which gives the type parameter `param` the types of its arguments.
    Call(String),
}

impl JoinFormName {
    fn headline(&self) -> String {
        match self {
            Self::If => "the branches of this `if` have different types".to_string(),
            Self::Match => "the arms of this `match` have different types".to_string(),
            Self::Array => "the elements of this array have different types".to_string(),
            Self::Loop => "the `break` values of this loop have different types".to_string(),
            Self::Closure => "the return values of this closure have different types".to_string(),
            Self::Coalesce => "the two sides of `??` have different types".to_string(),
            Self::Operator(op) | Self::Compound(op) => {
                format!("the two sides of `{op}` have different types")
            }
            Self::Compare => "the operands of this comparison have different types".to_string(),
            Self::Call(param) => {
                format!("the arguments for `{param}` of this call have different types")
            }
        }
    }
}

/// A rewrite or help that would join the members of a join.
pub(crate) enum JoinFix {
    /// Convert expression shown as plain help text.
    Convert(String),
    /// Write the type `ty` after the name of a `let` that is at `name`.
    Declare { name: Span, ty: String },
    /// Write the integer literal at `at` as the float literal `text`.
    FloatLiteral {
        at: Span,
        ty: &'static str,
        text: String,
    },
}

/// The enclosing function or closure for `CannotFail` and `QuestionOnOptional`.
#[derive(Clone)]
pub(crate) enum CannotFailTarget {
    Function {
        name: String,
        ret: String,
        ret_span: Option<Span>,
    },
    AnnotatedClosure {
        ret: String,
    },
    UnannotatedClosure,
}

/// Help variant for `NoConversion` (`E0216`).
#[derive(Clone)]
pub(crate) enum NoConversionHelp {
    Bound {
        param: String,
        to: String,
    },
    ToString {
        expr: String,
    },
    Variant {
        enum_name: String,
        variant: String,
        label: Option<String>,
        expr: String,
    },
    Extend {
        from: String,
        to: String,
    },
    MatchAndFail {
        to: String,
    },
}

/// A rewrite or help that would give a mismatched value the type expected.
#[derive(Clone)]
pub(crate) enum MismatchFix {
    Convert(String),
    /// A `string` `+` a value that is not one, as one interpolated literal of both operands.
    Interpolate {
        lhs: Operand,
        rhs: Operand,
    },
    /// A `string(arg)` call, over `call`, of a value that interpolation prints, as the literal
    /// `"{arg}"`.
    InterpolateCall {
        call: Span,
        arg: Span,
    },
    /// A value that interpolation prints, on one line, as the literal `"{value}"`.
    WrapInString(Span),
    /// A value two wrappers short of the expected type, in the outer one: `wrapper` is `Ok` or
    /// `Some`, and the value converts through the inner one.
    Wrap {
        wrapper: &'static str,
        value: Span,
    },
    /// A named function that mismatches an expected function type when wrapping it in a closure
    /// would type-check.
    WrapInClosure(String),
    /// A result value where its payload (or another result that `?` converts to) is expected:
    /// prose help offering `?` with no unsafe fix (ADR 0054).
    PassUp(Option<String>),
}

/// An operand of a `+` that interpolation joins: where it is written, and whether it is a
/// string literal, which loses its quote on the joined side instead of being wrapped.
#[derive(Clone, Copy)]
pub(crate) struct Operand {
    pub(crate) span: Span,
    pub(crate) literal: bool,
}

/// A `receiver?.member` whose receiver is an optional of an optional, so `?.` leaves `left`.
#[derive(Clone)]
pub(crate) struct Peel {
    /// The receiver as written.
    pub(crate) receiver: String,
    pub(crate) left: String,
    pub(crate) member: String,
    /// How many `?? None` the help puts around the receiver.
    pub(crate) layers: usize,
    /// Whether the diagnostic has the peel help. The peeled member may fail too.
    pub(crate) help: bool,
}

/// What the help of a `MayBeNone` tells the user to unwrap with `if let`.
#[derive(Clone)]
pub(crate) enum UnwrapHelp {
    /// The optional itself.
    It,
    /// Nothing: no `if let` of the optional gives a place that can be written.
    Nothing,
    /// A `.` on an optional of an optional: `?.` takes one layer only, so the help peels the
    /// other layers first. `receiver` and `member` are as written; `layers` is the count of
    /// `?? None`.
    Peel {
        receiver: String,
        member: String,
        layers: usize,
    },
}

/// The help of an E0062 that says what to unwrap. With `fix`, a `?.` fix comes beside it, so the
/// help also says why to unwrap.
fn unwrap_text(unwrap: UnwrapHelp, fix: bool) -> Option<String> {
    let lead = if fix {
        "to use the value only when it is present, unwrap"
    } else {
        "unwrap"
    };
    match unwrap {
        UnwrapHelp::It => Some(format!(
            "{lead} it with `if let`, `let ... else` or `?? return`"
        )),
        UnwrapHelp::Peel {
            receiver,
            member,
            layers,
        } => Some(peel_text("extra", &receiver, &member, layers)),
        UnwrapHelp::Nothing => None,
    }
}

#[cfg(test)]
thread_local! {
    /// How many words `string_index_names` has put into its set or looked up, on this thread.
    pub(crate) static NAME_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The names `bs`, `cs` and `i` that the help of a single index of a string writes. A name that
/// `base` holds as a whole word gets the first number from 2 that `base` does not hold. So the
/// help does not name `base` twice.
pub(crate) fn string_index_names(base: &str) -> [String; 3] {
    let words: FxHashSet<&str> = base
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|word| !word.is_empty())
        .inspect(|_| {
            #[cfg(test)]
            NAME_STEPS.set(NAME_STEPS.get() + 1);
        })
        .collect();
    ["bs", "cs", "i"].map(|name| {
        let mut fresh = name.to_owned();
        let mut number = 1;
        while {
            #[cfg(test)]
            NAME_STEPS.set(NAME_STEPS.get() + 1);
            words.contains(fresh.as_str())
        } {
            number += 1;
            fresh = format!("{name}{number}");
        }
        fresh
    })
}

/// The help "peel the `which` layer first": `receiver` with `layers` of `?? None` around it, then
/// `?.` and `member`. It says "layers" for more than one.
fn peel_text(which: &str, receiver: &str, member: &str, layers: usize) -> String {
    let plural = if layers > 1 { "s" } else { "" };
    let mut text = format!("peel the {which} layer{plural} first: `");
    text.reserve(receiver.len() + member.len() + layers * 10 + 4);
    text.extend(std::iter::repeat_n('(', layers));
    text.push_str(receiver);
    for _ in 0..layers {
        text.push_str(" ?? None)");
    }
    text.push_str("?.");
    text.push_str(member);
    text.push('`');
    text
}

/// Moving a token up to the code before it: the `gap` between them becomes a space.
#[derive(Clone, Copy)]
pub(crate) struct Join {
    pub(crate) gap: Span,
    /// Whether the move is always right, not only likely.
    pub(crate) safe: bool,
}

/// What an `else` at the start of a line should follow (E0006).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ElseOf {
    /// The `}` that closes an `if`.
    If,
    /// The value of a `let`, in `let pattern = value else { ... }`.
    Let,
}

/// What a comma follows, in a list that puts each on its own line.
#[derive(Clone, Copy)]
pub(crate) enum Member {
    Field,
    Variant,
    Arm,
}

impl std::fmt::Display for Member {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Member::Field => "field",
            Member::Variant => "variant",
            Member::Arm => "arm",
        })
    }
}

/// A logical word operator from another language (`ForeignSyntaxForm::LogicalWord`).
#[derive(Clone, Copy)]
pub(crate) enum LogicalWord {
    And,
    Or,
    Not,
}

/// A syntax form from another language that `ForeignSyntax` reports at `at`.
pub(crate) enum ForeignSyntaxForm {
    Func,
    Def,
    Impl,
    Trait,
    Async,
    ColonReturn,
    RefType { mutable: bool },
    Elif,
    StructBrace { name: Symbol },
    LogicalWord(LogicalWord),
    IncDec { inc: bool },
    Ternary,
    Try,
    MacroBang { name: Symbol },
    PipeClosure,
}

/// The idiom of another language that a `MatchIdiom` reports, at the diagnostic's span.
pub(crate) enum MatchIdiomForm {
    /// `switch` for `match`.
    Switch,
    /// `case` starting an arm; `remove` is `case ` and, for Swift's `case let .p`, `let ` and the
    /// `.`. It is `None` when no pattern follows, so removing them leaves an arm with no pattern.
    Case { remove: Option<Vec<Span>> },
    /// `default:` starting an arm.
    Default,
    /// `else` starting an arm, before its `=>`.
    Else,
    /// `->` after an arm's pattern.
    Arrow,
    /// `class` after `enum`; `remove` is it and the spaces after it.
    EnumClass { remove: Span },
    /// `::` between `name` and `member`.
    Path { name: String, member: String },
}

/// A pattern written another language's way. `form` is how Sisu writes it: `Rect(x, y)`.
pub(crate) enum ForeignPattern {
    /// Labels on the sub-patterns; `labels` are each `label: ` the fix deletes. It is `None` when
    /// a comment lies in one of them, which the fix would delete.
    Labels {
        form: String,
        labels: Option<Vec<Span>>,
    },
    /// Rust's braces, `Rect { w, h }`; `fix` is what the fix replaces, from the end of the name
    /// through the `}`, and the `(w, h)` that replaces it. It is `None` when a comment lies
    /// between the `{`, the sub-patterns and the `}`, which the fix would delete.
    Braces {
        form: String,
        fix: Option<(Span, String)>,
    },
    /// Type arguments, `Option<i64>.Some(v)`; the fix deletes them, unless `fix` is false because
    /// a comment lies in them. The type of the matched value gives them.
    TypeArgs { fix: bool },
    /// A leading `.` before a variant name, `.Variant`; deleting `remove` is safe when it cannot
    /// fuse tokens and no comment lies in the gap.
    LeadingDot { remove: Span, safe: bool },
}

/// The three error forms of `E0212` (`DotVariantNeedsEnum`).
pub(crate) enum DotVariantForm {
    /// No concrete enum or optional type is available at the expression site.
    Unknown {
        name: String,
        enums: Vec<String>,
        dot: Span,
        safe: bool,
    },
    /// The expected type is known and is neither an enum nor a one-layer optional enum.
    NotEnum { name: String, expected: String },
    /// Written type arguments follow `.Variant`; `fix` is true when no comment lies inside them.
    TypeArgs { fix: bool },
}

/// A range written another language's way. `start` and `end` are its bounds as written; each is
/// `None` when it is missing or did not parse, and the message then calls it `start` or `end`.
pub(crate) enum ForeignRange {
    /// `start..<end`; `remove` is the `<`, unless removing it leaves a range the parser rejects.
    /// `start` is `None` when the range has none, and the message calls it `start`.
    Exclusive {
        start: Option<String>,
        end: Option<String>,
        remove: Option<Span>,
    },
    /// `start...end`.
    Ellipsis {
        start: Option<String>,
        end: Option<String>,
    },
    /// `base[start:end]`, as Python and Go write a slice. `at` is the `:`, or the first negative
    /// bound when a bound is negative. A bound that is left out is `None`. `whole` is the `[:]`
    /// of `base[:]`, which the fix removes. `base_place` is true when `base` is a place that starts
    /// at a name or `self`, so that to count from `base.len()` reads the same place.
    Colon {
        base: Option<String>,
        base_place: bool,
        start: Option<ColonBound>,
        end: Option<ColonBound>,
        whole: Option<Span>,
    },
}

/// A bound of `base[start:end]`. Python counts a negative one from the end of `base`; Sisu has no
/// negative index.
pub(crate) enum ColonBound {
    /// The one-line text of a bound that is not negative, or `None` when a line break stays.
    Plain(Option<String>),
    /// A bound that starts with a minus, as `-1`, `-a * b` or `--1`.
    Negative,
}

/// How a range is wrong where the checker finds it.
pub(crate) enum RangeForm {
    /// A range with a missing bound, where only an index or a string's `get` can have one.
    MissingBound {
        missing: MissingBound,
        place: RangePlace,
    },
    /// `start..=` with no end in an index or a string's `get`, which is no range there: `quote` is
    /// its source text and the source text of `start`, each on one line, or `None` when one of
    /// them has no such text.
    NoEnd { quote: Option<(String, String)> },
    /// `base[..]` or `base[..=]`: the whole of `base`, which is `base`. `base` is `None` when it
    /// has no one-line text.
    NoBounds {
        base: Option<String>,
        inclusive: bool,
    },
    /// `base.get(..)` or `base.get(..=)`, a string's `get` of its whole value, written as `call`.
    /// `base` is `None` when it has no one-line text.
    NoBoundsGet {
        base: Option<String>,
        inclusive: bool,
        call: GetCall,
    },
}

/// How the `get` of a string is written.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum GetCall {
    /// `base.get(..)`.
    Plain,
    /// `base?.get(..)` on an optional: it is `base`.
    Safe,
    /// `base?.get(..)` where the `?.` failed (E0049 or E0062), so the call has no value to name.
    SafeFailed,
    /// `base.get(..)` on an optional `base`, checked on its payload. E0062 is the error, so the
    /// call has no value to name.
    Payload,
}

/// What an index into a string does with its element.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum IndexUsage {
    /// The element is read, or only part of a longer target.
    Read,
    /// The element is the whole target of an assignment.
    Write,
}

/// Which bound of a range is missing.
pub(crate) enum MissingBound {
    Start,
    End,
    /// `..`: both.
    Both,
    /// `..=`: both.
    BothInclusive,
}

/// Where a range with a missing bound stands, which gives the help.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RangePlace {
    ForSource,
    Elsewhere,
}

impl RangeForm {
    fn diagnostic(self, code: Code, at: Span) -> Diagnostic {
        const MISSING: &str =
            "a range with a missing bound can only be an index or a string's `get` argument";
        match self {
            Self::MissingBound { missing, place } => {
                let label = match missing {
                    MissingBound::Start => "this range has no start",
                    MissingBound::End => "this range has no end",
                    MissingBound::Both | MissingBound::BothInclusive => "this range has no bounds",
                };
                let help = match (missing, place) {
                    (MissingBound::Both, _) => {
                        "`..` alone is the whole value; write the value itself"
                    }
                    (_, RangePlace::ForSource) => {
                        "write both bounds, such as `0..n`, or use `loop` with a counter"
                    }
                    (_, RangePlace::Elsewhere) => {
                        "write the range where it is used: in an index or in a string's `get`"
                    }
                };
                Diagnostic::coded(code, at, MISSING)
                    .with_label(label)
                    .with_help(help)
            }
            Self::NoEnd { quote: None } => {
                Diagnostic::coded(code, at, "this `..=` range has no end")
                    .with_label("this range has no end")
                    .with_help("a `..=` range must have an end")
            }
            Self::NoEnd {
                quote: Some((range, start)),
            } => Diagnostic::coded(code, at, format!("`{range}` has no end"))
                .with_label("this range has no end")
                .with_help(format!("write `{start}..`")),
            Self::NoBounds { base, inclusive } => {
                let dots = if inclusive { "..=" } else { ".." };
                let (message, help) = match base {
                    None => (
                        format!("`[{dots}]` has no bounds"),
                        format!("`[{dots}]` gives the whole value, so it has no effect"),
                    ),
                    Some(base) if inclusive => (
                        format!("`{base}[{dots}]` has no bounds"),
                        format!("write `{base}`"),
                    ),
                    Some(base) => (
                        format!("`{base}[{dots}]` has no bounds"),
                        format!("`{base}[..]` is `{base}`; write `{base}`"),
                    ),
                };
                Diagnostic::coded(code, at, message)
                    .with_label("this range has no bounds")
                    .with_help(help)
            }
            Self::NoBoundsGet {
                base,
                inclusive,
                call: how,
            } => {
                let dots = if inclusive { "..=" } else { ".." };
                let Some(base) = base else {
                    return Diagnostic::coded(code, at, format!("`get({dots})` has no bounds"))
                        .with_label("this range has no bounds");
                };
                let (call, value) = match how {
                    GetCall::Plain => (format!("{base}.get"), Some(format!("Some({base})"))),
                    GetCall::Safe => (format!("{base}?.get"), Some(base)),
                    // The call is not `base`, so no help names a value for it.
                    GetCall::SafeFailed => (format!("{base}?.get"), None),
                    GetCall::Payload => (format!("{base}.get"), None),
                };
                let d = Diagnostic::coded(code, at, format!("`{call}({dots})` has no bounds"))
                    .with_label("this range has no bounds");
                match value {
                    Some(value) if inclusive => d.with_help(format!("write `{value}`")),
                    Some(value) => d.with_help(format!("`{call}(..)` is `{value}`")),
                    None => d,
                }
            }
        }
    }
}

/// A range index in the target of an assignment, as written: the source text of its parts, which
/// the help repeats so that a reader can copy it.
pub(crate) struct RangeTarget {
    /// The base of the range index, or `None` when a line break stays.
    pub(crate) base: Option<String>,
    /// The start, `None` when missing.
    pub(crate) start: Option<String>,
    /// The end that `..end` writes: for `..=b`, the next value, `b + 1`. `None` when missing.
    pub(crate) end: Option<String>,
    pub(crate) write: RangeWrite,
}

/// What the assignment does with the range index.
pub(crate) enum RangeWrite {
    /// `xs[a..b] op v` on an array.
    Array,
    /// `xs[a..b][i]tail op v` on an array, or `xs[a..b][i]tail.push(v)`. `index` is the index
    /// into `xs` (`a + i` or `i`), and `tail` holds later indexes. Either is `None` when a line
    /// break stays. `store` is what follows: ` = v`, ` += v`, or `.push(v)`.
    Element {
        index: Option<String>,
        tail: Option<String>,
        store: String,
    },
    /// `s[a..b] = t` on a string: `value` is `t`, in parentheses if it is more than one term.
    Replace { value: String },
    /// `s[a..b] += t` on a string: `value` is `t`, and `grouped` is `t` in parentheses if it is
    /// more than one term.
    Append { value: String, grouped: String },
    /// Any other compound assignment to a range of a string.
    Other,
    /// `xs[r]` with a stored `Range<i64>` value.
    ArrayValue,
    /// `s[r]` with a stored `Range<i64>` value.
    StringValue,
    /// Any of these on a base that is no place, such as a call: no write to it is allowed.
    Temporary,
}

/// The range index in the receiver of a `push` that is no place.
pub(crate) enum RangePush {
    /// The receiver is the range index: its one-line source text, or `None` when multiline.
    Slice(Option<String>),
    /// The receiver is an element of the range index.
    Element(RangeTarget),
}

impl RangeTarget {
    fn diagnostic(self, code: Code, at: Span) -> Diagnostic {
        let d = Diagnostic::coded(code, at, "cannot assign to this expression")
            .with_label("a range index gives a new value");
        match self.help() {
            Some(help) => d.with_help(help),
            None => d,
        }
    }

    /// The help, or `None` where no help fits yet.
    fn help(self) -> Option<String> {
        let Self {
            base,
            start,
            end,
            write,
        } = self;
        Some(match write {
            RangeWrite::Array => match base {
                Some(base) => format!("assign to each element, `{base}[i] = ...`, in a loop"),
                None => "assign to each element in a loop".to_string(),
            },
            RangeWrite::Element { index, tail, store } => match (base, index, tail) {
                (Some(base), Some(index), Some(tail)) => {
                    format!(
                        "write `{base}[{index}]{tail}{store}`; a range index counts from its start"
                    )
                }
                _ => {
                    "assign to an element of the base directly; a range index counts from its start"
                        .to_string()
                }
            },
            RangeWrite::Replace { value } => match base {
                Some(base) => {
                    let before = start.map(|start| format!("{base}[..{start}] + "));
                    let after = end.map(|end| format!(" + {base}[{end}..]"));
                    format!(
                        "build the new string, such as `{base} = {}{value}{}`",
                        before.unwrap_or_default(),
                        after.unwrap_or_default()
                    )
                }
                None => "build the new string from slices".to_string(),
            },
            RangeWrite::Append { value, grouped } => match (base, end) {
                (Some(base), Some(end)) => format!(
                    "build the new string, such as `{base} = {base}[..{end}] + {grouped} + {base}[{end}..]`"
                ),
                (Some(base), None) => format!("write `{base} += {value}`"),
                (None, _) => "build the new string from slices".to_string(),
            },
            RangeWrite::ArrayValue => "assign each element in a loop".to_string(),
            RangeWrite::StringValue => match base {
                Some(base) => format!("build the new string from slices of {base}"),
                None => "build the new string from slices".to_string(),
            },
            RangeWrite::Other => return None,
            RangeWrite::Temporary => match base {
                Some(base) => format!("store `{base}` in a `let mut` variable first"),
                None => "store the value in a `let mut` variable first".to_string(),
            },
        })
    }
}

/// The name of `NotVariantHere` with its first letter in lower case, and what that spells.
pub(crate) enum LowerName {
    /// No keyword: a binding. `true` and `false` are here too, as they are patterns.
    Binding(String),
    /// A keyword other than `true` and `false`.
    Keyword(String),
    /// A reserved word.
    Reserved(String),
}

/// What capitalizing a lower-case variant name gives (E0113).
pub(crate) enum VariantFix {
    /// The first character is not lower case (such as `_foo`), so capitalization changes nothing.
    None,
    /// A valid upper-case variant name, offered as an unsafe fix.
    Name(String),
    /// A keyword or built-in name, so no fix is offered.
    Taken { name: String, kind: BuiltIn },
}

/// The guard the help of `BoundTwice` or `ConstantInPattern` suggests.
pub(crate) enum GuardHelp {
    /// Written out: for `BoundTwice` the arm's pattern with the second binding renamed and the
    /// guard that compares the two, for `ConstantInPattern` a name and the guard.
    Rewritten(String),
    /// In words: the arm holds an `|`, whose other alternatives would not bind the name the
    /// guard reads.
    InWords,
}

/// What is wrong with a range pattern.
pub(crate) enum BadRange {
    /// It stands at a position of a type with no ranges, or its bounds are of one.
    Type,
    /// It matches no value: `5..=4`, `5..5`.
    Empty,
}

/// How a move reached a later use (`UseAfterMove`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MoveOriginKind {
    Direct,
    Branch,
    Loop,
}

/// Which kind of empty access triggered `UseAfterMove`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EmptyReason {
    Use,
    PrefixEmpty,
    PartEmpty,
    Take,
}

/// Loop context for `MoveRequired` when a `for` loop uses a bare move-only `Iterator` variable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ForMoveHelp {
    pub(crate) item: String,
    pub(crate) is_mut_local: bool,
}

/// Why a place or temporary cannot give up its value (`CannotMove`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CannotMoveCause {
    PlainParam {
        ty: String,
    },
    PlainSelf,
    ReadBinding {
        scrutinee: String,
        fix_at: Option<Span>,
        fix_scrutinee: bool,
    },
    GuardBinding,
    Element {
        array: String,
        index: String,
    },
    Temporary,
    TemporaryPart,
    SafeAccessField {
        root: String,
        field: String,
    },
    SafeAccessMoveSelf {
        root: String,
        method: String,
    },
    ForBinding,
    ForIterable {
        place: Option<String>,
    },
    ForIterableOnly,
    /// `move` of any variable captured by a closure.
    Capture,
}

/// What earlier access `Overlap` conflicts with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum OverlapEarlier {
    HeldRead,
    ReadBinding { binding: String },
    Take { index_overlap: bool },
    Guard,
}

/// Why a move-only type is rejected at a position that needs a copy (`MoveOnlyNeedsCopy`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum MoveOnlyReason {
    /// A conversion to `any`.
    ToAny,
    /// A type argument for a plain type parameter.
    PlainParam {
        param: String,
        owner: String,
        help: PlainParamHelp,
    },
    /// A method of a plain `extend<T>` block called on a move-only instantiation.
    ExtendNeedsCopy { param: String },
    /// A prelude `Iterable` method called on a move-only `Iterator`.
    IterableMethod { help: Option<IterableMethodHelp> },
    /// An associated type choice.
    AssocType,
    /// A slice of a move-only array.
    Slice,
    /// A repeat fill `[x; n]` of a move-only value.
    ArrayFill { written: String },
    /// `dbg(x)` on a move-only value.
    Dbg,
    /// A move-only value captured by a closure.
    ClosureCapture,
}

/// Receiver-aware help for a prelude `Iterable` method called on a move-only `Iterator`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum IterableMethodHelp {
    LetMut { name: String },
    Let { name: String },
    MutParam { name: String },
    Temporary,
}

/// The help offered for a plain type parameter rejected by `MoveOnlyNeedsCopy`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PlainParamHelp {
    /// The program's own function, method, struct, enum, or `extend`.
    AddNoCopy {
        param: String,
        owner: String,
        bounds: Vec<String>,
    },
    /// An interface's parameter, a conformance method, or a prelude item.
    None,
}

/// Why `NoCopy` is rejected at a position (`NoCopyNotAllowed`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum NoCopyReason {
    /// `extend S: NoCopy` on a struct; `already_marked` omits the help.
    ExtendStruct { name: String, already_marked: bool },
    /// `enum E: NoCopy` or `extend E: NoCopy`.
    Enum,
    /// `interface R: NoCopy`.
    InterfaceInherit,
    /// `any NoCopy`.
    Any,
    /// `interface I { type A: NoCopy }`.
    Assoc,
    /// `interface I<T: NoCopy>`.
    InterfaceParam,
}

/// How a parameter of a requirement or method receives its value (`MutDiffers`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ParamKind {
    Plain,
    Mut,
    Move,
}

/// A parameter of a requirement whose mode (`plain`, `mut` or `move`) the method does not share.
#[derive(Clone)]
pub(crate) struct MutDiffers {
    /// Where the requirement's parameter is named.
    pub(crate) at: Span,
    /// Its name.
    pub(crate) name: String,
    /// The requirement's parameter mode.
    pub(crate) want: ParamKind,
    /// The method's parameter mode.
    pub(crate) found: ParamKind,
}

/// The binding that W0002 names.
#[derive(Clone)]
pub(crate) enum NeverReassignedForm {
    /// A `let mut`. The fix removes `remove`: the `mut` and the white space after it, up to a
    /// comment.
    Let { remove: Span },
    /// A `mut` parameter. Removing its `mut` changes every caller, so there is no fix.
    Param,
    /// A method's `mut self`. The fix removes `remove`: the `mut` and the white space after it,
    /// up to a comment. It is `safe` when no call of the method has a diagnostic that exists only
    /// because the method takes `mut self`: the fix then changes no caller.
    SelfParam { remove: Span, safe: bool },
}

/// What is wrong with a conformance.
#[derive(Clone)]
pub(crate) enum ConformanceForm {
    /// The signatures of the requirements that no method meets. `generated` says why the compiler
    /// writes none for a language interface.
    Missing {
        signatures: Vec<String>,
        generated: Option<Ungenerated>,
    },
    /// The method `method`, written as `found` at the diagnostic's span, which the requirement
    /// `want` does not accept.
    Wrong {
        method: String,
        found: String,
        want: String,
        /// The method takes `mut self` or `move self`, and the requirement does not accept it.
        mut_self: bool,
        self_move: bool,
        mut_differs: Option<MutDiffers>,
    },
    /// The method `method` of an `extend` block, which is no requirement; `target` is the type
    /// that its own block would extend.
    NotRequirement { method: String, target: String },
    /// The choice of the associated type `name`, which none of the interfaces `of` declares.
    NotAssociated { name: String, of: Vec<String> },
}

/// Why the compiler writes no conformance of a language interface for a type.
#[derive(Clone)]
pub(crate) enum Ungenerated {
    /// It writes none for the type at all: a class has no `Eq`, and nothing has an `Ord` but
    /// the built-in numbers, `char` and `string`.
    Never,
    /// The rule for the type needs `leaf` to have the interface, and it has none.
    Since(String),
}

/// Why an interface cannot be `any` (`CannotBeAny`).
#[derive(Clone)]
pub(crate) enum NotAny {
    /// The requirement `method` takes the type that has it, `Self`, in a place that is not its
    /// receiver.
    TakesSelf { method: String },
    /// The requirement `method` returns `ret`, which names `Self`.
    Returns { method: String, ret: String },
    /// The requirement `method` has type parameters of its own.
    Generic { method: String },
    /// The interface `owner` has the associated type `assoc`.
    Assoc { owner: String, assoc: String },
    /// The interface inherits `inherited`, written with its arguments, one of which names `Self`.
    InheritsSelf { inherited: String },
}

/// How `any` is written wrongly (`AnyForm`).
#[derive(Clone)]
pub(crate) enum AnyFormKind {
    /// `any I?`: `bare`, which is `written`, is `any I`, and `layers` `?` follow it.
    Optional {
        written: String,
        bare: Span,
        layers: usize,
    },
    /// `any A & B`, with the interfaces as written.
    Several { first: String, second: String },
}

/// How an attribute is written in another way (`AttributeForm`).
pub(crate) enum AttributeFormKind {
    /// An attribute on the same line as the declaration `next` that follows it. `gap` is the
    /// horizontal space between the attribute and `next`.
    SameLine {
        next: String,
        gap: Span,
        indent: String,
    },
    /// An attribute on the same line as another attribute that follows it. `gap` is the horizontal
    /// space between the two attributes.
    SameLineAttribute { gap: Span, indent: String },
    /// Empty `()` after an attribute.
    EmptyParens,
    /// Horizontal space between `@` and the attribute name.
    SpaceAfterAt,
    /// `=` between an argument's label and its value.
    EqualsAfterLabel,
}

/// Help kind for `UnknownAttribute`.
pub(crate) enum UnknownAttributeHelp {
    /// A dotted name, reserved for later use.
    Dotted,
    /// A single-segment name close to a known attribute.
    Similar(&'static str),
    /// No close match; lists every known attribute from the table.
    List(Vec<String>),
}

/// Which part of a `@test` function's signature is invalid (`TestSignature`).
pub(crate) enum TestForm {
    /// Type parameters (`<T>`) are not allowed on `@test`.
    TypeParams,
    /// Value parameters (`(x: i64)`) are not allowed on `@test`.
    Params,
    /// Return types other than `unit` are not allowed on `@test`.
    ReturnType,
}

/// How an attribute argument does not fit (`AttributeArgument`).
pub(crate) enum AttributeArgumentKind {
    /// An interpolated string in an attribute argument.
    InterpolatedString,
    /// A non-literal expression in an attribute argument.
    NotLiteral,
    /// Arguments passed to an attribute that takes none. `at` is `(` through `)`.
    TakesNoArguments { attr: &'static str },
    /// An argument without a label. `fix` is true when inserting `only_label: ` is safe.
    MissingLabel {
        only_label: Option<&'static str>,
        fix: bool,
    },
    /// A label that the attribute does not accept.
    UnknownLabel {
        attr: &'static str,
        label: String,
        similar: Option<&'static str>,
    },
    /// A required argument omitted from an attribute.
    MissingReason {
        attr: &'static str,
        label: &'static str,
    },
    /// An integer argument whose value is outside `min..=max`.
    IntOutOfRange {
        label: &'static str,
        min: u64,
        max: u64,
    },
    /// A string argument that is empty or holds only whitespace.
    EmptyString { label: &'static str },
    /// A string argument that holds a line break.
    LineBreakInString { label: &'static str },
    /// A string argument that holds a control character other than a line break.
    ControlCharInString { label: &'static str },
    /// An argument label written twice on the same attribute.
    LabelTwice { label: &'static str, first: Span },
    /// An argument value whose kind does not match the parameter's kind.
    WrongKind {
        label: &'static str,
        expected: &'static str,
        found: &'static str,
    },
}

/// Additional help attached to `DefinedTwice` for specific collision rules.
#[derive(Clone, Copy)]
pub(crate) enum DefinedTwiceHelp {
    /// Two extensions of an interface with associated types fail the head-disjoint rule.
    ExtensionHeadClash,
}

/// Why an `extend` block cannot extend.
#[derive(Clone)]
pub(crate) enum CannotExtendForm {
    /// The target is a built-in type.
    BuiltIn,
    /// The target is a prelude or language interface extended outside the prelude.
    PreludeInterface { method: Option<String> },
    /// The target is a type parameter.
    TypeParam,
    /// A type parameter of the block that `target`, as written, does not name. `remove` is the
    /// text from `extend` to the target, which holds the list of type parameters, when the fix
    /// may take the list out and leave one space.
    Unused {
        target: String,
        remove: Option<Span>,
    },
    /// The target or an interface argument, as written, names an associated type.
    Associated,
    /// A listed conformance, as written, names an associated type in an interface argument.
    ListedAssociated,
    /// The target is an `any` type, an interface value.
    Any,
}

/// Why a type must conform to an interface.
#[derive(Clone)]
pub(crate) enum NotConformForm {
    /// The type conforms to `via`, at the diagnostic's span, which requires `interface` at
    /// `requires`, nowhere a user can see for the prelude's. `extend` is the block that would add
    /// the conformance, when the type has none.
    Inherited {
        via: String,
        requires: Option<Span>,
        extend: Option<String>,
        /// A conformance the type has already, whose bound fails: the bound as written there,
        /// and where it is.
        needs: Option<(String, Span)>,
        /// The help for that bound: the bound to add to a type parameter, or the class or enum
        /// to make conform.
        add: Option<AddBound>,
        make: Option<Make>,
    },
    /// The type is converted to `any I`, which asks for the interface. `origin` is where that
    /// `any I` comes from: the declared type, a parameter, a return, or the member of a join.
    Any { origin: Option<MismatchOrigin> },
    /// A bound of a declaration, written at `bound` (nowhere a user can see for the prelude's),
    /// needs it. `implied` holds the text of an associated type and of its base, when `bound` is
    /// that associated type: no one writes the bound there. `add` is the bound that a type
    /// parameter would need. A bound of the prelude has `label` in its place, and so has a bound
    /// of the program that nothing else names (see `BoundLabel`). `make` is the class or enum
    /// with no conformance, which the help shows how to give one.
    Bound {
        bound: Option<Span>,
        implied: Option<Implied>,
        label: Option<BoundLabel>,
        make: Option<Make>,
        add: Option<AddBound>,
        array_iterator_help: bool,
        /// A conformance the type has already, whose bound fails: the bound as written there,
        /// and where it is.
        needs: Option<(String, Span)>,
        /// Set when the type is the error type of a result: the message says that it is no error
        /// type, and the help is the one of this form.
        error_side: Option<ErrorSide>,
    },
    /// A conformance meets the interface, but its associated type differs from the bound's
    /// required type.
    BindingMismatch {
        assoc: String,
        expected: String,
        found: String,
        bound: Option<Span>,
    },
}

/// How the unmet bound of the error type of a result helps.
#[derive(Clone)]
pub(crate) enum ErrorSide {
    /// The error type is a type parameter without the bound.
    Param(AddBound),
    /// The error type is a type of the program, with no conformance to `Error`: `keyword` and
    /// `name` are how its declaration starts.
    Declared { keyword: &'static str, name: String },
    /// The error type is a built-in type.
    BuiltIn,
    /// The error type is an optional. `whole` is the result that the `?` should end: `(i64 | E)?`.
    Optional { whole: String },
    /// The error type conforms by a conformance whose own bound fails, so no help is exact.
    Failing,
}

impl ErrorSide {
    /// The help of the form.
    fn help(&self) -> Option<String> {
        match self {
            ErrorSide::Param(add) => Some(add.help_with("add the bound")),
            ErrorSide::Declared { keyword, name } => {
                Some(format!("conform it: `{keyword} {name}: Error`"))
            }
            ErrorSide::BuiltIn => {
                Some("use `string` for a message, or an enum that conforms to `Error`".to_string())
            }
            ErrorSide::Optional { whole } => {
                Some(format!("for an optional result, write `{whole}`"))
            }
            ErrorSide::Failing => None,
        }
    }
}

/// An associated type, as written, and its base: the text of an implied bound.
#[derive(Clone)]
pub(crate) struct Implied {
    pub(crate) written: String,
    pub(crate) base: String,
}

/// How the label names a bound that fails: on the call, for a bound of the prelude or of a
/// block, and on the type that holds the part, for a bound of the program.
#[derive(Clone)]
pub(crate) enum BoundLabel {
    /// The type itself fails the bound.
    Call { need: Option<BlockNeed> },
    /// A part of the type fails the bound: `part` does not conform to the interface.
    Since {
        part: String,
        need: Option<BlockNeed>,
    },
    /// A bound that the program writes, with no call of a method: the type holds `part`, which
    /// does not conform to the interface.
    Holds { part: String },
    /// The error type of a result, which does not conform to `Error`.
    Written,
}

impl BoundLabel {
    /// The words of the label for a type `ty` that fails `interface`.
    fn text(&self, ty: &str, interface: &str) -> String {
        match self {
            BoundLabel::Call { need: None } => "required by the bound of this call".to_string(),
            BoundLabel::Call { need: Some(need) } => {
                format!("`{}` needs `{}: {interface}`", need.method, need.stands)
            }
            BoundLabel::Since { part, need: None } => format!(
                "required by the bound of this call, since `{part}` does not conform to `{interface}`"
            ),
            BoundLabel::Since {
                part,
                need: Some(need),
            } => format!(
                "`{}` needs `{}: {interface}`, and `{part}` does not conform to `{interface}`",
                need.method, need.stands
            ),
            BoundLabel::Holds { part } => {
                format!("`{ty}` holds `{part}`, which does not conform to `{interface}`")
            }
            BoundLabel::Written => format!("does not conform to `{interface}`"),
        }
    }
}

/// A class or an enum that the help says to make conform to an interface, written with its
/// arguments. It is the type itself, or a part of the type that fails a bound of a conformance
/// that the program writes.
#[derive(Clone)]
pub(crate) struct Make {
    pub(crate) ty: String,
    pub(crate) interface: String,
}

/// The help that makes a type meet an interface: the bound to add, or the class or enum to give a
/// conformance.
fn conform_help(add: Option<&AddBound>, make: Option<&Make>) -> Option<String> {
    match (add, make) {
        (Some(add), _) => Some(add.help()),
        (None, Some(Make { ty, interface })) => {
            Some(format!("make `{ty}` conform to `{interface}`"))
        }
        (None, None) => None,
    }
}

/// The bound of a block that fails for the receiver of a method that a call writes as a function,
/// as `NotConform` names it on a call of the method.
#[derive(Clone)]
pub(crate) struct BlockBound {
    pub(crate) interface: String,
    pub(crate) label: BoundLabel,
    pub(crate) make: Option<Make>,
    pub(crate) add: Option<AddBound>,
    /// Whether the method can take the other arguments of the call. The help says to fix them
    /// when it cannot. In the `self` form, only the count, a label or a type argument decide it:
    /// the checker types the first argument before it knows the method.
    pub(crate) takes: bool,
}

/// The method of a prelude block that has the bound, and the type that stands for the block's
/// type parameter at the call: the program wrote that type, not the name in the prelude. The
/// label names them when the call is of that method.
#[derive(Clone)]
pub(crate) struct BlockNeed {
    pub method: String,
    pub stands: String,
}

/// What the report of a missing operator (`NoOperator`) says besides the missing operator.
#[derive(Clone)]
pub(crate) enum NoOperatorForm {
    /// `==` or `!=` on an `any` type, which has no `Eq`.
    Any,
    /// An operator of the type, with the help to make `make` conform: the type itself, or the
    /// part inside a type whose conformance has a bound that fails.
    Operator { make: Option<Make> },
    /// `&`, `|`, or `^` on `bool`.
    BoolBitwise { op: &'static str },
    /// `~` on `bool` where no integer is expected.
    BoolBitNot,
    /// `&=` or `|=` on a `bool` place.
    BoolCompound {
        logical: &'static str,
        place: Option<String>,
    },
    /// `^=` on a `bool` place.
    BoolCompoundXor,
}

/// Shape of a `NeedsParentheses` diagnostic (`E0195`).
#[derive(Clone)]
pub(crate) enum NeedsParenthesesForm {
    /// A bitwise operator mixed with arithmetic, `??`, a different bitwise operator, or a shift.
    Mix {
        outer: &'static str,
        inner: Vec<(&'static str, Span)>,
        two_shifts: bool,
    },
    /// A bitwise operator flanked by two comparison or equality operators.
    BetweenComparisons {
        op: &'static str,
        left_cmp: Span,
        right_cmp: Span,
        detail: Option<(String, String)>,
    },
}

/// Parameter mode named in `ClosureParamMode` (`E0201`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ClosureMode {
    Plain,
    Mut,
    Move,
}

/// Where a disallowed projection appears in an associated type binding (`E0197`).
#[derive(Clone, Copy)]
pub(crate) enum ProjectionInBindingForm {
    /// Inside a type parameter's bound, such as `T: Iterator<Item = [S.Item]>`.
    TypeParam,
    /// Inside an associated type's bound, such as `type Iter: Iterator<Item = Iter.Item>`.
    AssocType,
}

/// Where a missing bound goes.
#[derive(Clone)]
pub(crate) enum BoundSite {
    /// A type parameter, by name.
    Param(String),
    /// An associated type, by name, in the `interface` that declares it.
    Assoc { interface: String, name: String },
}

/// A bound that a type parameter or an associated type lacks: `site`, then every bound it would
/// have, in order.
#[derive(Clone)]
pub(crate) struct AddBound {
    pub(crate) site: BoundSite,
    pub(crate) bounds: Vec<String>,
}

impl AddBound {
    /// The help that tells what to write.
    fn help(&self) -> String {
        self.help_with("add a bound")
    }

    /// `help`, with `lead` in place of "add a bound" for a type parameter.
    fn help_with(&self, lead: &str) -> String {
        let bounds = self.bounds.join(" & ");
        match &self.site {
            BoundSite::Param(param) => format!("{lead}: `{param}: {bounds}`"),
            BoundSite::Assoc { interface, name } => {
                format!("add a bound in `{interface}`: `type {name}: {bounds}`")
            }
        }
    }
}

/// Help shown on [`DiagnosticKind::CannotInferAtUse`] when no later use settles the type.
#[derive(Clone)]
pub(crate) enum CannotInferUseHelp {
    /// Untyped `let` initialized with `None` or `[]`.
    Literal { binding: String, literal: Literal },
    /// Untyped `let` initialized with another open expression.
    Binding {
        binding: String,
        placeholder: &'static str,
    },
    /// Non-local open `None` or `[]`.
    Value(Literal),
}

/// One candidate's formatted result type in [`AmbiguousHelp::Each`]. `whole` is false when
/// formatting cut the type with `...`, so no `: <T>` fix is offered for it.
#[derive(Clone)]
pub(crate) struct AmbiguousResult {
    pub(crate) ty: String,
    pub(crate) whole: bool,
}

/// How [`DiagnosticKind::Ambiguous`] guides the user to pick one answer.
#[derive(Clone)]
pub(crate) enum AmbiguousHelp {
    /// Some answers share a result type, and at least one is unique: show one `let`.
    One {
        call: String,
        binding: String,
        ty: String,
    },
    /// Every answer has its own result type: `results` aligns 1-to-1 with `interfaces`, and
    /// `let_name` adds `: <T>` fixes for an untyped `let`.
    Each {
        results: Vec<AmbiguousResult>,
        let_name: Option<Span>,
    },
}

/// Why an argument of an inherited interface is rejected (`E0151`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InheritedArgumentForm {
    /// Built from a type parameter of the inheriting interface.
    BuiltParam,
    /// Names an associated type on a non-generic interface.
    Assoc,
    /// Names an associated type on a generic interface.
    AssocGeneric,
}

/// What an interface holds that it should not.
#[derive(Clone, Copy)]
pub(crate) enum InterfaceBodyForm {
    /// A `{` after a requirement.
    Body,
    /// A field.
    Field,
}

/// What a built-in name is, and so why a program cannot take it.
#[derive(Clone, Copy)]
pub(crate) enum BuiltIn {
    /// The name of a built-in type.
    Type,
    /// The name of an interface the language declares: `Display`, `Eq`, `Ord` or `AnyObject`.
    Interface,
    /// A keyword.
    Keyword,
    /// A constructor milestone 8's prelude takes: `Some`, `Ok` or `Err`.
    Constructor,
}

impl BuiltIn {
    /// How `BuiltInName` and `VariantCase` name this kind of reserved word.
    fn phrase(self) -> &'static str {
        match self {
            Self::Type => "is a built-in type",
            Self::Interface => "is a built-in interface",
            Self::Constructor => "is a built-in name",
            Self::Keyword => "is a keyword",
        }
    }
}

/// Why no value of an enum or struct can be built.
pub(crate) enum Unbuilt {
    /// An enum or a struct, and the links that lead from it back to it: each holder (`D.Q` or
    /// `K.d`) and the type it holds. `first_struct` is the first struct on the chain, which the
    /// help names.
    Chain {
        links: Vec<(String, String)>,
        first_struct: Option<String>,
    },
}

/// What the report of a missing `mut` offers for the argument.
pub(crate) enum MissingFix {
    /// The place fits the parameter: the safe fix that adds `mut `.
    Add,
    /// A place that `mut` would still make an error (E0170 or E0171), or that is not known: no
    /// fix and no help.
    NoFix,
    /// A `let` local `name`, passed as `arg`.
    Let { name: String, arg: String },
    /// Anything else: only a local copy can change.
    Copy,
}

/// The function hidden by a local binding called as a function (E0052).
#[derive(Clone, Copy)]
pub(crate) enum HiddenFunction {
    User(Span),
    Prelude,
    Poisoned,
}

/// How a `mut` argument at a parameter that is not `mut` names its callee.
pub(crate) enum NotMutForm {
    /// A callee that the program writes, by the parameter `name` of `callee`.
    Written {
        name: String,
        callee: String,
        declared: Option<Span>,
    },
    /// A built-in, by the `position` of the argument, from 1, and the `callee` as written.
    Unnamed { position: usize, callee: String },
    /// A variant, written `shown`.
    Variant { shown: String },
}

/// Why an argument cannot be passed `mut`.
pub(crate) enum NotPlace {
    /// A binding or a field that cannot change.
    Immutable(Immutable),
    /// `self`, with the `take` of a struct or an enum method, and none for a class.
    SelfValue(SelfTake),
    /// A value that is no place: a call, a literal.
    Temporary,
    /// A range index of the kind of value `SliceOf` says.
    Range(SliceOf),
}

/// What a range index gives: a new `string` or a new array.
#[derive(Clone, Copy)]
pub(crate) enum SliceOf {
    String,
    Array,
}

/// The `?.` form of `MutArgumentType`: the place reads as an optional and is written as what
/// the field stores.
pub(crate) struct ChainForm {
    /// The place as written, when it is on one line.
    pub(crate) shown: Option<String>,
    pub(crate) label: ChainLabel,
}

/// Which type of a `?.` place the parameter's type misses.
pub(crate) enum ChainLabel {
    /// The parameter has the type that the place is written as.
    WriteType,
    /// The parameter has the type that the place reads as, and the field `field` cannot hold it.
    WritesNone { field: String },
    /// The place reads as what it is written as: no place exists when `head` is `None`.
    NoPlace { head: Option<String> },
    /// Any other type.
    Other,
}

/// What follows the `let` in front of a field.
pub(crate) enum LetField {
    /// A field that ends the line: deleting `remove`, from the `let` to the next token, fixes it.
    Whole { remove: Span },
    /// Anything else; `field` is `name: Type`, or a placeholder when none follows, and `mutable`
    /// whether `mut` follows the `let`.
    Other { mutable: bool, field: String },
}

/// Why a place cannot change; each `declared` is the name where it was declared.
pub(crate) enum Immutable {
    /// `redeclared` when the `let` shadows a `let mut`, in its scope or an outer one.
    Let {
        declared: Span,
        redeclared: bool,
    },
    Param {
        declared: Span,
    },
    MoveParam {
        declared: Span,
    },
    MoveSelf {
        declared: Span,
    },
    /// Bound by `keyword`: `for`, `if let` or `while let`.
    Unwrapped {
        keyword: &'static str,
        declared: Span,
    },
    /// A top-level constant.
    Constant {
        declared: Span,
    },
    /// The plain `self` of a struct or an enum method.
    StructSelf(SelfTake),
}

/// How an argument that is passed `mut` meets the receiver of a `mut self` call.
#[derive(Clone, Copy)]
pub(crate) enum ReceiverForm {
    /// The argument is the receiver's place.
    Same,
    /// The argument is inside the receiver.
    ArgumentInside,
    /// The receiver is inside the argument.
    ReceiverInside,
}

/// How the plain `self` of a struct or an enum method can change.
#[derive(Clone, Copy)]
pub(crate) enum SelfTake {
    /// The fix makes the method take `mut self`, by writing `mut ` before its `self` at the span.
    Fix(Span),
    /// A plain `self` requirement binds the method, so it keeps its `self`: it copies it.
    Copy,
    /// The method takes `move self`, so the user must rebind it as `let mut s = move self`.
    MoveSelf,
}

/// What a write changes of its root.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Written {
    /// The root itself: `t = v`.
    Whole,
    /// An element of the root: `t[i] = v`.
    Element,
    /// A part of the root, through a struct field: `t.n = v` or `t.i.xs[0] = v`.
    Part,
}
impl From<DiagnosticKind> for Diagnostic {
    #[expect(
        clippy::too_many_lines,
        reason = "one arm per diagnostic code, so the table reads in one place"
    )]
    fn from(kind: DiagnosticKind) -> Diagnostic {
        let code = kind.code();
        match kind {
            DiagnosticKind::AssignToImmutable {
                name,
                at,
                written,
                cause,
            } => {
                let what = match written {
                    Written::Whole => "",
                    Written::Element => "an element of ",
                    Written::Part => "a part of ",
                };
                let d = Diagnostic::coded(code, at, format!("cannot assign to {what}`{name}`"));
                immutable_cause(d, &name, written != Written::Whole, &cause)
            }
            DiagnosticKind::PushToImmutable {
                name,
                at,
                cause,
                method,
            } => {
                let method = method.map_or("push", |method| method.as_str());
                let d = Diagnostic::coded(code, at, format!("cannot change `{name}`"))
                    .with_label(format!("`{method}` changes `{name}`"));
                immutable_cause(d, &name, true, &cause)
            }
            DiagnosticKind::UnreachableCode { at } => {
                Diagnostic::coded(code, at, "unreachable code")
            }
            DiagnosticKind::NeverReassigned {
                name,
                at,
                form: NeverReassignedForm::Let { remove },
            } => Diagnostic::coded(code, at, format!("`{name}` is never reassigned")).with_fix(Fix {
                message: "declare it with `let`".to_string(),
                safe: true,
                edits: vec![Edit {
                    span: remove,
                    replacement: String::new(),
                }],
            }),
            DiagnosticKind::NeverReassigned {
                name,
                at,
                form: NeverReassignedForm::Param,
            } => Diagnostic::coded(
                code,
                at,
                format!("`{name}` is never reassigned, so its `mut` changes nothing for the caller"),
            )
            .with_label("never reassigned"),
            DiagnosticKind::NeverReassigned {
                at,
                form: NeverReassignedForm::SelfParam { remove, safe },
                ..
            } => Diagnostic::coded(
                code,
                at,
                "`self` is never reassigned, so its `mut` changes nothing",
            )
            .with_label("never reassigned")
            .with_fix(Fix {
                message: "remove `mut`".to_string(),
                safe,
                edits: vec![Edit {
                    span: remove,
                    replacement: String::new(),
                }],
            }),
            DiagnosticKind::LeadingBinaryMinus { at } => {
                Diagnostic::coded(code, at, "a line cannot start with a binary `-`").with_help(
                    "to continue the previous line, end it with `-`; to negate, write `-x`",
                )
            }
            DiagnosticKind::UnclosedBracket {
                bracket,
                at,
                next_item,
            } => {
                let d = Diagnostic::coded(code, at, format!("unclosed `{bracket}`"));
                match next_item {
                    Some(next) => d.with_secondary(next, "next item starts here before `}`"),
                    None => d,
                }
            }
            DiagnosticKind::BraceOnNewLine { at, join } => {
                let d = Diagnostic::coded(
                    code,
                    at,
                    "`{` must be on the same line as `fn`, `struct`, `enum`, `interface`, `extend`, `if`, `else`, `match`, `while`, `for` or `loop`",
                );
                match join {
                    Some(join) => d.with_fix(join_fix(
                        "move `{` to the end of the line above",
                        "if this `{` opens the block above, move it to the end of that line",
                        join,
                    )),
                    None => d,
                }
            }
            DiagnosticKind::BracketOnNewLine { at } => {
                Diagnostic::coded(code, at, "`[` cannot start a line here")
                    .with_help("add a comma, or put `[` on the line of its array")
            }
            DiagnosticKind::ElseOnNewLine { at, of, join } => {
                let (message, fix, unsafe_fix) = match of {
                    ElseOf::If => (
                        "`else` must be on the same line as the closing `}`",
                        "move `else` after the `}`",
                        "if this `else` belongs to the `if` above, move it after the `}`",
                    ),
                    ElseOf::Let => (
                        "`else` must be on the same line as the value of the `let`",
                        "move `else` after the value",
                        "if this `else` belongs to the `let` above, move it after the value",
                    ),
                };
                let d = Diagnostic::coded(code, at, message);
                match join {
                    Some(join) => d.with_fix(join_fix(fix, unsafe_fix, join)),
                    None => d,
                }
            }
            DiagnosticKind::UnexpectedClosingBracket {
                bracket,
                at,
                opened,
            } => {
                let d = Diagnostic::coded(code, at, format!("unexpected `{bracket}`"));
                match opened {
                    Some((open, span)) => d.with_secondary(span, format!("`{open}` opened here")),
                    None => d,
                }
            }
            DiagnosticKind::DigitSeparator { at } => {
                Diagnostic::coded(code, at, "`_` must sit between digits")
            }
            DiagnosticKind::IntegerTooLarge {
                text,
                at,
                negative,
                float_help,
            } => {
                let word = if negative { "small" } else { "large" };
                let d = Diagnostic::coded(
                    code,
                    at,
                    format!("`{text}` is too {word} for any integer type"),
                );
                if float_help {
                    d.with_help(format!("write it as a float literal: `{text}.0`"))
                } else {
                    d
                }
            }
            DiagnosticKind::FloatNeedsDigits { at, fix } => {
                let side = if fix.start() > at.start() { "after" } else { "before" };
                Diagnostic::coded(code, at, "a float needs digits on both sides of `.`").with_fix(
                    Fix {
                        message: format!("write a `0` {side} the `.`"),
                        safe: true,
                        edits: vec![Edit {
                            span: fix,
                            replacement: "0".to_string(),
                        }],
                    },
                )
            }
            DiagnosticKind::ExponentNeedsDigits { at } => {
                Diagnostic::coded(code, at, "an exponent needs digits")
            }
            DiagnosticKind::FloatOutOfRange { ty, at, use_at } => {
                let mut d = Diagnostic::coded(code, at, format!("literal out of range for `{ty}`"));
                if let Some(use_at) = use_at {
                    d = d.with_secondary(use_at, format!("this use makes it an `{ty}`"));
                }
                d
            }
            DiagnosticKind::BasePrefixUpperCase {
                prefix,
                safe,
                at,
            } => {
                let d = Diagnostic::coded(code, at, "base prefixes are lower case");
                match safe {
                    Some(safe) => d.with_fix(Fix {
                        message: "write the prefix in lower case".to_string(),
                        safe,
                        edits: vec![Edit {
                            span: Span::new(at.end() - 1, at.end()),
                            replacement: prefix.to_ascii_lowercase().to_string(),
                        }],
                    }),
                    None => d,
                }
            }
            DiagnosticKind::BasePrefixWithoutDigits { prefix, at } => {
                Diagnostic::coded(code, at, format!("`0{prefix}` needs at least one digit"))
            }
            DiagnosticKind::DigitOutsideBase { digit, radix, at } => {
                let base = match radix {
                    2 => "a binary",
                    8 => "an octal",
                    _ => "a hexadecimal",
                };
                Diagnostic::coded(code, at, format!("`{digit}` is not {base} digit"))
            }
            DiagnosticKind::UnexpectedCharacter { c, at } => {
                let d = Diagnostic::coded(code, at, format!("unexpected character {}", shown(c)));
                match c {
                    '\u{FEFF}' if at.start() == 0 => d.with_fix(Fix {
                        message: "remove the byte order mark at the start of the file".to_string(),
                        safe: true,
                        edits: vec![Edit {
                            span: at,
                            replacement: String::new(),
                        }],
                    }),
                    _ => d,
                }
            }
            DiagnosticKind::Expected { what, found, at } => {
                Diagnostic::coded(code, at, format!("expected {what}, found {found}"))
            }
            DiagnosticKind::DoubleQuestion { found, at } => {
                Diagnostic::coded(code, at, format!("expected an expression, found {found}"))
                    .with_help("to apply `?` twice, write `(x?)?`")
            }
            DiagnosticKind::JumpTakesBlock {
                keyword,
                at,
                grouped,
            } => {
                let d = Diagnostic::coded(
                    code,
                    at,
                    format!("`{keyword}` takes the `{{ ... }}` after it as its value"),
                );
                match grouped {
                    Some(grouped) => d.with_help(format!(
                        "to keep the block as the body, put the jump in `( )`: `({grouped})`"
                    )),
                    None => d,
                }
            }
            DiagnosticKind::LetTakesNoType {
                at,
                with_else,
                join,
            } => {
                let what = if with_else {
                    "`let ... else`"
                } else {
                    "`let` pattern"
                };
                // The parser stops at the type, so it has not read the rest of the statement: the
                // fixed source can have an error of its own, and the fix is not safe. An `else` on
                // a later line moves after the value, as E0006 would ask next.
                let mut fix = unsafe_fix("remove the type", at, "");
                if let Some(gap) = join {
                    fix.message = "remove the type, and move `else` after the value".to_string();
                    fix.edits.push(Edit {
                        span: gap,
                        replacement: " ".to_string(),
                    });
                }
                Diagnostic::coded(code, at, format!("a {what} takes no type")).with_fix(fix)
            }
            DiagnosticKind::Var { at, field } => {
                let d = Diagnostic::coded(code, at, "there is no `var` in Sisu");
                if field {
                    d.with_help("a field is written `name: Type`, with no `var` or `mut`")
                } else {
                    d.with_help("Sisu declares a variable with `let mut`")
                }
            }
            DiagnosticKind::FieldComma {
                at,
                member,
                replacement,
            } => {
                let message = if replacement.is_empty() {
                    "remove the `,`"
                } else {
                    "replace the `,` with `;`"
                };
                Diagnostic::coded(
                    code,
                    at,
                    format!("{member}s are separated by a line break or `;`, not `,`"),
                )
                .with_help(format!("put each {member} on its own line"))
                .with_fix(Fix {
                    message: message.to_string(),
                    safe: true,
                    edits: vec![Edit {
                        span: at,
                        replacement,
                    }],
                })
            }
            DiagnosticKind::FieldLet { at, rest } => {
                let d = Diagnostic::coded(code, at, "a field takes no `let`");
                match rest {
                    LetField::Whole { remove } => d.with_fix(Fix {
                        message: "remove the `let`".to_string(),
                        safe: true,
                        edits: vec![Edit {
                            span: remove,
                            replacement: String::new(),
                        }],
                    }),
                    LetField::Other {
                        mutable: true,
                        field,
                    } => d.with_help(format!("drop the `let`: `mut {field}`")),
                    LetField::Other {
                        mutable: false,
                        field,
                    } => d.with_help(format!("write it bare: `{field}`")),
                }
            }
            DiagnosticKind::MethodNeedsSelf { at } => {
                Diagnostic::coded(code, at, "a method needs `self` as its first parameter")
                    .with_help("static methods are not supported yet")
            }
            DiagnosticKind::InterfaceBody { at, form } => {
                let d = Diagnostic::coded(
                    code,
                    at,
                    "an interface holds only method signatures and associated types",
                );
                match form {
                    InterfaceBodyForm::Body => d.with_help("write the body in each conforming type"),
                    InterfaceBodyForm::Field => d,
                }
            }
            DiagnosticKind::InterfaceAsType {
                name,
                written,
                at,
                any,
                layers,
                alias,
                error_type,
            } => {
                let d = Diagnostic::coded(
                    code,
                    at,
                    format!("`{name}` is an interface, not a type"),
                );
                if error_type {
                    return d.with_help(
                        "use a type parameter `E: Error`, or an enum that conforms to `Error`",
                    );
                }
                // `Shape?` takes `(any Shape)?`, which has parentheses and keeps each `?`.
                let value = if layers == 0 {
                    format!("any {}", written.as_deref().unwrap_or_default())
                } else {
                    format!(
                        "(any {}){}",
                        written.as_deref().unwrap_or_default(),
                        "?".repeat(layers)
                    )
                };
                match written {
                    Some(_) if alias && any => d.with_help(format!(
                        "use `{value}` for a value of any conforming type"
                    )),
                    Some(_) if alias => d,
                    Some(written) if any => d.with_help(format!(
                        "use a type parameter: `T: {written}`, or `{value}` for a value of any conforming type"
                    )),
                    Some(written) => d.with_help(format!("use a type parameter: `T: {written}`")),
                    None => d,
                }
            }
            DiagnosticKind::ConformanceBody {
                ty,
                interface,
                at,
                form,
            } => match form {
                ConformanceForm::Missing {
                    signatures,
                    generated,
                } => {
                    let d =
                        Diagnostic::coded(code, at, format!("`{ty}` does not meet `{interface}`"));
                    let d = match generated {
                        None => d,
                        Some(Ungenerated::Never) => {
                            d.with_label(format!("`{ty}` gets no generated `{interface}`"))
                        }
                        Some(Ungenerated::Since(leaf)) => d.with_label(format!(
                            "`{ty}` gets no generated `{interface}`, since `{leaf}` has none"
                        )),
                    };
                    let help = match signatures.as_slice() {
                        [one] => format!("add `{one}`"),
                        _ => format!("add:\n{}", signatures.join("\n")),
                    };
                    d.with_help(help)
                }
                ConformanceForm::Wrong {
                    method,
                    found,
                    want,
                    mut_self,
                    self_move,
                    mut_differs,
                } => {
                    let mut d = Diagnostic::coded(
                        code,
                        at,
                        format!("`{method}` does not match `{interface}`'s requirement"),
                    )
                    .with_label(format!("found `{found}`"))
                    .with_help(format!("`{interface}` requires `{want}`"));
                    if self_move {
                        d = d.with_note("an interface requirement cannot be met by `move self`");
                    } else if mut_self {
                        d = d.with_note("the requirement's `self` is not `mut`");
                    }
                    match mut_differs {
                        Some(MutDiffers {
                            at,
                            name,
                            want,
                            found,
                        }) => {
                            let label = match (want, found) {
                                (ParamKind::Move, _) => {
                                    format!("the requirement's parameter `{name}` is `move`")
                                }
                                (_, ParamKind::Move) => {
                                    format!("the requirement's parameter `{name}` is not `move`")
                                }
                                (ParamKind::Mut, _) => {
                                    format!("the requirement's parameter `{name}` is `mut`")
                                }
                                (ParamKind::Plain, _) => {
                                    format!("the requirement's parameter `{name}` is not `mut`")
                                }
                            };
                            d.with_secondary(at, label)
                        }
                        None => d,
                    }
                }
                ConformanceForm::NotRequirement { method, target } => Diagnostic::coded(
                    code,
                    at,
                    format!("`{method}` is not a requirement of `{interface}`"),
                )
                .with_help(format!("move it to `extend {target} {{ ... }}`")),
                ConformanceForm::NotAssociated { name, of } => Diagnostic::coded(
                    code,
                    at,
                    format!(
                        "`{name}` is not an associated type of {}",
                        listed(&of, "or")
                    ),
                ),
            },
            DiagnosticKind::ConformsTwice {
                ty,
                interface,
                at,
                first,
                generic,
            } => {
                let d =
                    Diagnostic::coded(code, at, format!("`{ty}` conforms to `{interface}` twice"));
                let d = if first.in_prelude() {
                    d
                } else {
                    d.with_secondary(first, "first conformance here")
                };
                if generic {
                    d.with_help(
                        "a type conforms to an interface once for each list of the interface's type arguments",
                    )
                } else {
                    d
                }
            }
            DiagnosticKind::NotConform {
                ty,
                interface,
                at,
                form,
            } => {
                let message = match &form {
                    NotConformForm::Bound {
                        error_side: Some(_),
                        ..
                    } => format!("`{ty}` is not an error type"),
                    _ => format!("`{ty}` does not conform to `{interface}`"),
                };
                let d = Diagnostic::coded(code, at, message);
                match form {
                    NotConformForm::Inherited {
                        via,
                        requires,
                        extend,
                        needs,
                        add,
                        make,
                    } => {
                        let note = format!("`{via}` requires `{interface}`");
                        let d = match requires {
                            Some(requires) => d.with_secondary(requires, note),
                            None => d.with_label(note),
                        };
                        let d = match needs {
                            Some((bound, at)) => {
                                d.with_secondary(at, format!("this conformance needs `{bound}`"))
                            }
                            None => d,
                        };
                        match extend {
                            Some(block) => d.with_help(format!("write `{block}`")),
                            None => match conform_help(add.as_ref(), make.as_ref()) {
                                Some(help) => d.with_help(help),
                                None => d,
                            },
                        }
                    }
                    NotConformForm::Any { origin } => {
                        match origin.map(|origin| origin.text(&format!("`any {interface}`"))) {
                            Some((None, text)) => d.with_label(text),
                            // No diagnostic points into the prelude, and this one has no note.
                            Some((Some(at), _)) if at.in_prelude() => d,
                            Some((Some(at), text)) => d.with_secondary(at, text),
                            None => d,
                        }
                    }
                    NotConformForm::Bound {
                        bound,
                        implied,
                        label,
                        make,
                        add,
                        needs,
                        array_iterator_help,
                        error_side,
                    } => {
                        let d = match label {
                            Some(label) => d.with_label(label.text(&ty, &interface)),
                            None => d,
                        };
                        let d = match (bound, implied) {
                            (Some(bound), Some(Implied { written, base })) => d.with_secondary(
                                bound,
                                format!("`{written}` needs `{base}: {interface}`"),
                            ),
                            (Some(bound), None) => d.with_secondary(bound, "required by this bound"),
                            // A bound of the prelude has no span, so `implied` is not shown.
                            (None, _) => d,
                        };
                        let d = match needs {
                            Some((bound, at)) => {
                                d.with_secondary(at, format!("this conformance needs `{bound}`"))
                            }
                            None => d,
                        };
                        if array_iterator_help {
                            d.with_help("bound it by `Iterable` instead")
                        } else {
                            let help = match &error_side {
                                Some(side) => side.help(),
                                None => conform_help(add.as_ref(), make.as_ref()),
                            };
                            match help {
                                Some(help) => d.with_help(help),
                                None => d,
                            }
                        }
                    }
                    NotConformForm::BindingMismatch {
                        assoc,
                        expected,
                        found,
                        bound,
                    } => {
                        let d = d.with_label(format!(
                            "`{ty}.{assoc}` is `{found}`, expected `{expected}`"
                        ));
                        match bound {
                            Some(bound) if !bound.in_prelude() => {
                                d.with_secondary(bound, "required by this bound")
                            }
                            _ => d,
                        }
                    }
                }
            }
            DiagnosticKind::CannotExtend { written, at, form } => {
                let (message, remove, help) = match form {
                    CannotExtendForm::BuiltIn => (
                        format!("`{written}` is a built-in type; only the prelude extends it"),
                        None,
                        None,
                    ),
                    CannotExtendForm::PreludeInterface { method } => (
                        format!("only the prelude can extend `{written}`"),
                        None,
                        method.map(|method| {
                            format!("write a function: `fn {method}<S: {written}>(s: S)`")
                        }),
                    ),
                    CannotExtendForm::TypeParam => (
                        format!(
                            "`extend` takes a struct or enum, and `{written}` is a type parameter"
                        ),
                        None,
                        None,
                    ),
                    CannotExtendForm::Unused { target, remove } => (
                        format!("`{written}` does not appear in `{target}`"),
                        remove,
                        None,
                    ),
                    CannotExtendForm::Associated => (
                        format!("an `extend` block cannot name an associated type in `{written}`"),
                        None,
                        None,
                    ),
                    CannotExtendForm::ListedAssociated => (
                        format!("a conformance cannot name an associated type in `{written}`"),
                        None,
                        None,
                    ),
                    CannotExtendForm::Any => (
                        format!(
                            "`extend` takes a struct or enum, and `{written}` is an interface value"
                        ),
                        None,
                        None,
                    ),
                };
                let d = Diagnostic::coded(code, at, message);
                let d = match help {
                    Some(help) => d.with_help(help),
                    None => d,
                };
                match remove {
                    Some(span) => d.with_fix(Fix {
                        message: "remove the type parameters".to_string(),
                        safe: true,
                        edits: vec![Edit {
                            span,
                            replacement: " ".to_string(),
                        }],
                    }),
                    None => d,
                }
            }
            DiagnosticKind::Ambiguous {
                method,
                receiver,
                interfaces,
                at,
                help,
            } => {
                let d = Diagnostic::coded(
                    code,
                    at,
                    format!(
                        "`{method}` on `{receiver}` could come from {}",
                        listed(&interfaces, "or")
                    ),
                );
                match help {
                    Some(AmbiguousHelp::One { call, binding, ty }) => {
                        d.with_help(format!("annotate the result: `let {binding}: {ty} = {call}`"))
                    }
                    Some(AmbiguousHelp::Each { results, let_name }) => {
                        let items: Vec<String> = interfaces
                            .iter()
                            .zip(&results)
                            .map(|(interface, result)| {
                                format!("`{interface}` gives `{}`", result.ty)
                            })
                            .collect();
                        let mut d = d.with_help(format!(
                            "{}; write the type of the result to pick one",
                            join_items(&items, "and")
                        ));
                        if let Some(name) = let_name {
                            let at = name.end_point();
                            for (interface, result) in interfaces.iter().zip(&results) {
                                if result.whole {
                                    d = d.with_fix(unsafe_fix(
                                        &format!("write `: {}` to pick `{interface}`", result.ty),
                                        at,
                                        &format!(": {}", result.ty),
                                    ));
                                }
                            }
                        }
                        d
                    }
                    None => d,
                }
            }
            DiagnosticKind::BoundTooWide {
                kind,
                written,
                limit,
                at,
            } => Diagnostic::coded(
                code,
                at,
                format!(
                    "the {} `{written}` gives more than {limit} inherited interfaces",
                    kind.noun()
                ),
            )
            .with_help(
                "an interface that inherits one interface twice, with different arguments, \
                 doubles this number at each level",
            ),
            DiagnosticKind::NoOperator {
                ty,
                op,
                at,
                leaf,
                form,
                needs,
            } => {
                let since = leaf.map(|leaf| format!(", since `{leaf}` has none"));
                let (message, label, help) = match form {
                    NoOperatorForm::Any => (
                        format!("`{ty}` has no `{op}`"),
                        format!("this has type `{ty}`"),
                        None,
                    ),
                    NoOperatorForm::Operator { make } => (
                        format!("`{ty}` has no `{op}`{}", since.unwrap_or_default()),
                        format!("this has type `{ty}`"),
                        conform_help(None, make.as_ref()),
                    ),
                    NoOperatorForm::BoolBitwise { op: raw } => {
                        let help = match raw {
                            "&" => "if you meant logical and, use `&&`",
                            "|" => "if you meant logical or, use `||`",
                            "^" => "use `!=` for exclusive or of two `bool`s",
                            _ => unreachable!("only `&`, `|`, and `^` use BoolBitwise"),
                        };
                        (
                            format!("`{ty}` has no `{op}`"),
                            format!("this has type `{ty}`"),
                            Some(help.to_string()),
                        )
                    }
                    NoOperatorForm::BoolBitNot => (
                        format!("`{ty}` has no `{op}`"),
                        format!("this has type `{ty}`"),
                        Some("use `!` for a `bool`".to_string()),
                    ),
                    NoOperatorForm::BoolCompound { logical, place } => {
                        let help = match place {
                            Some(place) => {
                                format!("Sisu has no `{logical}=`; write `{place} = {place} {logical} ...`")
                            }
                            None => format!("Sisu has no `{logical}=`; assign with `{logical}`"),
                        };
                        (
                            format!("`{ty}` has no `{op}`"),
                            format!("this has type `{ty}`"),
                            Some(help),
                        )
                    }
                    NoOperatorForm::BoolCompoundXor => (
                        format!("`{ty}` has no `{op}`"),
                        format!("this has type `{ty}`"),
                        Some("use `!=` for exclusive or of two `bool`s".to_string()),
                    ),
                };
                let d = Diagnostic::coded(code, at, message).with_label(label);
                let d = match needs {
                    Some((bound, at)) => {
                        d.with_secondary(at, format!("this conformance needs `{bound}`"))
                    }
                    None => d,
                };
                match help {
                    Some(help) => d.with_help(help),
                    None => d,
                }
            }
            DiagnosticKind::PayloadTooLarge {
                name,
                kind,
                instance,
                holds,
                holder,
                at,
                used,
            } => {
                let noun = kind.noun();
                // The span is the declaration, which holds the other types in an instance only.
                let this = if instance {
                    format!("an instance of this {noun}")
                } else {
                    format!("this {noun}")
                };
                let (message, label) = match (holder, kind) {
                    (Some(holder), _) => (
                        format!(
                            "{noun} `{name}` can make the payload of `{holder}` {PAYLOAD_LIMIT_GIB} GiB or more"
                        ),
                        Some(format!("`{holder}` holds {this} inline")),
                    ),
                    (None, payload_limit::Kind::Enum) => (
                        format!("the payload of enum `{name}` can be {PAYLOAD_LIMIT_GIB} GiB or more"),
                        held_label(&this, holds, "other enums", "structs"),
                    ),
                    (None, payload_limit::Kind::Struct) => (
                        format!("struct `{name}` can be {PAYLOAD_LIMIT_GIB} GiB or more"),
                        held_label(&this, holds, "enums", "other structs"),
                    ),
                };
                let d = Diagnostic::coded(code, at, message);
                let d = match label {
                    Some(label) => d.with_label(label),
                    None => d,
                };
                let d = match used {
                    Some(used) => d.with_secondary(used, "the instance is used here"),
                    None => d,
                };
                let whole = match kind {
                    payload_limit::Kind::Enum => "payload",
                    payload_limit::Kind::Struct => "struct",
                };
                d.with_help(format!(
                    "a {whole} must be less than {PAYLOAD_LIMIT_GIB} GiB. Hold a part in an array. \
                     An array field adds the size of three pointers."
                ))
            }
            DiagnosticKind::NotAnInterface { written, at, kind } => {
                let d = Diagnostic::coded(
                    code,
                    at,
                    format!("`{written}` is {}, not an interface", kind.named()),
                );
                match (kind, written.strip_prefix("any ")) {
                    (NotInterface::Any, Some(interface)) => {
                        d.with_help(format!("name the interface without `any`: `{interface}`"))
                    }
                    _ => d,
                }
            }
            DiagnosticKind::SelfOutside { at } => Diagnostic::coded(
                code,
                at,
                "`Self` is valid only inside a struct, enum, interface or `extend` block",
            ),
            DiagnosticKind::InheritanceCycle { name, at, through } => {
                let message = if through.is_empty() {
                    format!("`{name}` inherits from itself")
                } else {
                    format!(
                        "`{name}` inherits from itself, through {}",
                        cycle_listed(&through)
                    )
                };
                Diagnostic::coded(code, at, message)
            }
            DiagnosticKind::AliasCycle {
                name,
                at,
                through,
                steps,
            } => {
                let message = if through.is_empty() {
                    format!("type alias `{name}` refers to itself")
                } else {
                    format!(
                        "type alias `{name}` refers to itself through {}",
                        cycle_listed(&through)
                    )
                };
                // The labels follow the names: a cut list shows the first steps only.
                let mut steps = steps;
                if cycle_shown(&through).1 > 0 {
                    steps.truncate(CYCLE_SHOWN);
                }
                let d = Diagnostic::coded(code, at, message)
                    .with_help("use an enum or a struct for a type that holds itself");
                steps.into_iter().fold(d, |d, (from, to, span)| {
                    d.with_secondary(span, format!("`{from}` uses `{to}` here"))
                })
            }
            DiagnosticKind::AliasTooLarge {
                ty,
                at,
                limit,
                check,
            } => Diagnostic::coded(
                code,
                at,
                if check {
                    format!(
                        "with `{ty}`, the type aliases of this program have built more than {} distinct types",
                        thousands(limit)
                    )
                } else {
                    format!(
                        "the type that `{ty}` names holds more than {} distinct types",
                        thousands(limit)
                    )
                },
            )
            .with_help("hold an inner part in a field of an enum or a struct"),
            DiagnosticKind::AnyForm { at, form } => match form {
                AnyFormKind::Optional {
                    written,
                    bare,
                    layers,
                } => {
                    let marks = "?".repeat(layers);
                    let value = if layers == 1 {
                        "an optional interface value".to_string()
                    } else {
                        format!("an interface value under {layers} optional layers")
                    };
                    Diagnostic::coded(code, at, format!("`{written}{marks}` needs parentheses"))
                        .with_help(format!("write `({written}){marks}` for {value}"))
                        .with_fix(Fix {
                            message: "add parentheses".to_string(),
                            safe: true,
                            edits: vec![
                                Edit {
                                    span: Span::new(bare.start(), bare.start()),
                                    replacement: "(".to_string(),
                                },
                                Edit {
                                    span: Span::new(bare.end(), bare.end()),
                                    replacement: ")".to_string(),
                                },
                            ],
                        })
                }
                AnyFormKind::Several { first, second } => {
                    let d = Diagnostic::coded(code, at, "`any` takes one interface");
                    if first == "NoCopy" || second == "NoCopy" {
                        d
                    } else {
                        d.with_help(format!(
                            "declare an interface that inherits `{first}` and `{second}`, and use it after `any`"
                        ))
                    }
                }
            },
            DiagnosticKind::MutMarkerMissing {
                at,
                name,
                position,
                callee,
                declared,
                fix,
            } => {
                let message = match &name {
                    Some(name) => format!(
                        "the parameter `{name}` of `{callee}` is `mut`, so its argument needs `mut`"
                    ),
                    None => {
                        format!("argument {position} of `{callee}` is `mut`, so it needs `mut`")
                    }
                };
                let d = Diagnostic::coded(code, at, message).with_label("needs `mut`");
                let d = match declared {
                    Some(declared) => d.with_secondary(declared, "declared `mut` here"),
                    None => d,
                };
                match fix {
                    MissingFix::Add => d.with_fix(insert_mut("add `mut`", at)),
                    MissingFix::Let { name, arg } => d.with_help(format!(
                        "declare `{name}` with `let mut`, and pass `mut {arg}`"
                    )),
                    MissingFix::Copy if declared.is_some() => match name {
                        Some(name) => d.with_help(format!(
                            "to change only a local copy, remove `mut` here and write \
                             `let mut {name} = {name}` in the body"
                        )),
                        None => d,
                    },
                    MissingFix::NoFix | MissingFix::Copy => d,
                }
            }
            DiagnosticKind::MutMarkerNotMut { at, fix_end, form } => {
                let fix = Fix {
                    message: "remove `mut`".to_string(),
                    safe: true,
                    edits: vec![Edit {
                        span: Span::new(at.start(), fix_end),
                        replacement: String::new(),
                    }],
                };
                let d = match form {
                    NotMutForm::Written {
                        name,
                        callee,
                        declared,
                    } => {
                        let d = Diagnostic::coded(
                            code,
                            at,
                            format!("the parameter `{name}` of `{callee}` is not `mut`"),
                        )
                        .with_label("not a `mut` parameter");
                        match declared {
                            Some(declared) => {
                                d.with_secondary(declared, "declared without `mut` here")
                            }
                            None => d,
                        }
                    }
                    NotMutForm::Unnamed { position, callee } => Diagnostic::coded(
                        code,
                        at,
                        format!("argument {position} of `{callee}` is not `mut`"),
                    )
                    .with_label("not a `mut` parameter"),
                    NotMutForm::Variant { shown } => Diagnostic::coded(
                        code,
                        at,
                        format!(
                            "`{shown}(…)` takes no `mut` argument: it copies each value into its \
                             field"
                        ),
                    )
                    .with_label("no `mut` here")
                    .with_help("a constructor takes plain values, never `mut` arguments"),
                };
                d.with_fix(fix)
            }
            DiagnosticKind::MutNotArgument {
                at,
                binding,
                fix_end,
            } => {
                let d = Diagnostic::coded(code, at, "`mut` marks an argument for a `mut` parameter")
                    .with_label("not an argument");
                let d = if binding {
                    d.with_help(
                        "a value is copied when it is bound; to change it, bind it with `let mut`",
                    )
                } else {
                    d
                };
                d.with_fix(Fix {
                    message: "remove `mut`".to_string(),
                    safe: true,
                    edits: vec![Edit {
                        span: Span::new(at.start(), fix_end),
                        replacement: String::new(),
                    }],
                })
            }
            DiagnosticKind::MutArgumentNotPlace { at, name, cause } => {
                let d = Diagnostic::coded(
                    code,
                    at,
                    "a `mut` argument must be a place: a variable, a field of a mutable place, \
                     or an element of one of these",
                );
                mut_not_place(d, &name, &cause)
            }
            DiagnosticKind::MutArgumentType {
                at,
                arg,
                name,
                position,
                callee,
                found,
                want,
                declared,
                declared_as,
                promotes,
                chain,
            } => {
                let param = match &name {
                    Some(name) => format!("the parameter `{name}` of `{callee}`"),
                    None => format!("argument {position} of `{callee}`"),
                };
                let (d, help) = if let Some(ChainForm { shown, label }) = chain {
                    let label = match label {
                        ChainLabel::WriteType | ChainLabel::Other => format!(
                            "this reads as `{found}`, but `{callee}` reads and writes back \
                             `{want}`"
                        ),
                        ChainLabel::WritesNone { field } => format!(
                            "`{callee}` can write `None` back, and the field `{field}` cannot \
                             hold `None`"
                        ),
                        ChainLabel::NoPlace { head } => {
                            let head = head.map_or_else(
                                || "the value".to_string(),
                                |head| format!("`{head}`"),
                            );
                            format!(
                                "{head} can be `None`, and then there is no place to store back to"
                            )
                        }
                    };
                    let message = match shown {
                        Some(shown) => {
                            format!("`{shown}` can be missing, so it cannot be a `mut` argument")
                        }
                        None => {
                            "a path through `?.` can be missing, so it cannot be a `mut` argument"
                                .to_string()
                        }
                    };
                    (Diagnostic::coded(code, at, message).with_label(label), None)
                } else {
                    let message = match name {
                        Some(_) => format!(
                            "the `mut` argument `{arg}` has type `{found}`, but {param} has \
                             type `{want}`"
                        ),
                        None => format!(
                            "{param} has type `{want}`, but its `mut` argument has type \
                             `{found}`"
                        ),
                    };
                    let note = if promotes {
                        format!(
                            "a `mut` argument must have exactly the parameter's type: the \
                             callee can store `None`, which {} `{found}` cannot hold",
                            indefinite(&found)
                        )
                    } else {
                        format!(
                            "a `mut` argument must have exactly the parameter's type: the \
                             callee stores {} `{want}` back into the place",
                            indefinite(&want)
                        )
                    };
                    let d = Diagnostic::coded(code, at, message)
                        .with_label(format!("has type `{found}`"));
                    (d, Some(note))
                };
                let d = match declared {
                    Some(declared) => {
                        d.with_secondary(declared, format!("declared `{declared_as}` here"))
                    }
                    None => d,
                };
                match help {
                    Some(help) => d.with_help(help),
                    None => d,
                }
            }
            DiagnosticKind::MutPlaceTwice {
                first,
                second,
                shown,
                inside,
                receiver: Some((method, form)),
            } => {
                // `shown` is inside `outer`, or both are the same place.
                let outer = inside.as_ref().unwrap_or(&shown);
                let (own, other, tail) = match form {
                    ReceiverForm::Same => (&shown, &shown, ""),
                    ReceiverForm::ArgumentInside => (outer, &shown, ", which is inside it,"),
                    ReceiverForm::ReceiverInside => (&shown, outer, ", which holds it,"),
                };
                Diagnostic::coded(
                    code,
                    second,
                    format!("`{method}` can change `{own}`, and this call also passes `{other}`{tail} as `mut`"),
                )
                .with_label("passed `mut` here")
                .with_secondary(
                    first,
                    format!("`{method}` takes `mut self`, so it can change `{own}`"),
                )
            }
            DiagnosticKind::MutPlaceTwice {
                first,
                second,
                shown,
                inside,
                receiver: None,
            } => {
                let message = match inside {
                    Some(outer) => {
                        format!("`{shown}` is inside `{outer}`, which this call also passes `mut`")
                    }
                    None => format!(
                        "`{shown}` is passed `mut` twice: each `mut` argument needs its own place"
                    ),
                };
                Diagnostic::coded(code, second, message)
                    .with_label("passed again here")
                    .with_secondary(first, "first passed here")
            }
            DiagnosticKind::LetElseCanFinish { at, in_result } => {
                let help = if in_result {
                    "end the block with `fail`, `return`, `break`, `continue` or `panic(...)`"
                } else {
                    "end the block with `return`, `break`, `continue` or `panic(...)`"
                };
                Diagnostic::coded(
                    code,
                    at,
                    "the `else` block of a `let ... else` must not finish",
                )
                .with_label("the block can finish here")
                .with_help(help)
            }
            DiagnosticKind::LetElseValueEndsInBrace { at } => Diagnostic::coded(
                code,
                at,
                "the value of a `let ... else` cannot end in `}`",
            )
            .with_label("this ends in `}`")
            .with_fix(Fix {
                message: "put the value in `( )`".to_string(),
                safe: true,
                edits: vec![
                    Edit {
                        span: Span::new(at.start(), at.start()),
                        replacement: "(".to_string(),
                    },
                    Edit {
                        span: Span::new(at.end(), at.end()),
                        replacement: ")".to_string(),
                    },
                ],
            }),
            DiagnosticKind::RefutablePattern {
                at,
                shown,
                always: true,
            } => Diagnostic::coded(code, at, "a `let` without `else` takes only a name or `_`")
                .with_label(format!("`{shown}` always matches"))
                .with_help("use `match`"),
            DiagnosticKind::RefutablePattern {
                at,
                shown,
                always: false,
            } => Diagnostic::coded(code, at, "this pattern can fail to match")
                .with_label(format!("`{shown}` may not match"))
                .with_help("add an `else` block that does not finish, or use `if let` or `match`"),
            DiagnosticKind::StructFieldMut { keyword, remove } => {
                Diagnostic::coded(code, keyword, "a field of a struct has no `mut`")
                    .with_label("delete this word")
                    .with_help("a `let mut` holder can change each field")
                    .with_fix(Fix {
                        message: "remove the `mut`".to_string(),
                        safe: true,
                        edits: vec![Edit {
                            span: remove,
                            replacement: String::new(),
                        }],
                    })
            }
            DiagnosticKind::MoveRequired {
                name,
                at,
                mut_param,
                safe_fix,
                paren,
                for_loop,
            } => {
                let d = Diagnostic::coded(
                    code,
                    at,
                    format!("`{name}` is move-only, so this needs `move`"),
                );
                if let Some(ForMoveHelp { item, is_mut_local }) = for_loop {
                    let (label, help) = if mut_param {
                        (
                            format!("`{name}` is a `mut` parameter, so it does not own its value"),
                            format!("write `while let {item} = {name}.next()`"),
                        )
                    } else if is_mut_local {
                        (
                            format!("this would copy `{name}`, and `{name}` has no copy"),
                            format!(
                                "write `for {item} in move {name}` to consume it, or `while let {item} = {name}.next()` to keep it"
                            ),
                        )
                    } else {
                        (
                            format!("this would copy `{name}`, and `{name}` has no copy"),
                            format!("write `for {item} in move {name}` to consume it"),
                        )
                    };
                    d.with_label(label).with_help(help)
                } else if mut_param {
                    d.with_label(format!(
                        "`{name}` is a `mut` parameter, so it does not own its value"
                    ))
                    .with_help(format!(
                        "take the value and leave another: `exchange(mut {name}, new)`"
                    ))
                } else {
                    let move_text = if paren {
                        format!("(move {name})")
                    } else {
                        format!("move {name}")
                    };
                    let d = d
                        .with_label(format!("this would copy `{name}`, and `{name}` has no copy"))
                        .with_help(format!(
                            "write `{move_text}` to hand it over, and `{name}` is then empty"
                        ));
                    if safe_fix {
                        let edits = if paren {
                            vec![
                                Edit {
                                    span: Span::new(at.start(), at.start()),
                                    replacement: "(move ".to_string(),
                                },
                                Edit {
                                    span: Span::new(at.end(), at.end()),
                                    replacement: ")".to_string(),
                                },
                            ]
                        } else {
                            vec![Edit {
                                span: Span::new(at.start(), at.start()),
                                replacement: "move ".to_string(),
                            }]
                        };
                        d.with_fix(Fix {
                            message: format!("write `{move_text}`"),
                            safe: true,
                            edits,
                        })
                    } else {
                        d
                    }
                }
            }
            DiagnosticKind::UseAfterMove {
                name,
                path,
                moved_path,
                at,
                moved_at,
                origin,
                reason,
            } => {
                let primary = match reason {
                    EmptyReason::Use => format!("use of `{name}` after its move"),
                    EmptyReason::PrefixEmpty => {
                        format!("`{moved_path}` is empty, so this cannot reach `{path}`")
                    }
                    EmptyReason::PartEmpty => {
                        format!("`{moved_path}` is empty, so `{path}` is incomplete")
                    }
                    EmptyReason::Take => format!(
                        "this takes `{path}` after the arguments run, and `{path}` is then empty"
                    ),
                };
                let secondary = match origin {
                    MoveOriginKind::Direct => format!("`{moved_path}` moved here"),
                    MoveOriginKind::Branch => format!("`{moved_path}` moved here, on one path"),
                    MoveOriginKind::Loop => {
                        format!("`{moved_path}` moved here, on an earlier turn of this loop")
                    }
                };
                Diagnostic::coded(code, at, format!("`{name}` may be empty here"))
                    .with_label(primary)
                    .with_secondary(moved_at, secondary)
                    .with_help(format!("set `{name}` again, or use it before the move"))
            }
            DiagnosticKind::CannotMove { name, at, cause } => {
                let message = if matches!(cause, CannotMoveCause::Temporary) {
                    "this needs no `move`".to_string()
                } else {
                    format!("`{name}` cannot give up its value")
                };
                let d = Diagnostic::coded(code, at, message);
                match cause {
                    CannotMoveCause::PlainParam { ty } => d
                        .with_label(format!("`{name}` is a plain parameter, so it only reads"))
                        .with_help(format!("take it as `move {name}: {ty}`")),
                    CannotMoveCause::PlainSelf => d
                        .with_label("`self` only reads here")
                        .with_help("write `move self`"),
                    CannotMoveCause::ReadBinding {
                        scrutinee,
                        fix_at,
                        fix_scrutinee,
                    } => {
                        let d = d.with_label(format!("`{name}` only reads `{scrutinee}`"));
                        if let Some(fix_span) = fix_at {
                            d.with_fix(Fix {
                                message: format!("write `move {scrutinee}`"),
                                safe: true,
                                edits: vec![Edit {
                                    span: Span::new(fix_span.start(), fix_span.start()),
                                    replacement: "move ".to_string(),
                                }],
                            })
                        } else if fix_scrutinee {
                            d.with_help(format!("write `move {scrutinee}` on the scrutinee"))
                        } else {
                            d
                        }
                    }
                    CannotMoveCause::GuardBinding => d
                        .with_label("a guard only reads")
                        .with_help("move it in the arm's body"),
                    CannotMoveCause::Element { array, index } => d
                        .with_label("an element stays in its array")
                        .with_help(format!(
                            "take it with `exchange(mut {array}[{index}], new)` or `{array}.pop()`"
                        )),
                    CannotMoveCause::Temporary => d
                        .with_label("a temporary needs no `move`")
                        .with_help("delete `move`"),
                    CannotMoveCause::TemporaryPart => {
                        d.with_label("the rest of the temporary is released here")
                    }
                    CannotMoveCause::SafeAccessField { root, field } => d
                        .with_label(format!("`{root}` may be `None`"))
                        .with_help(format!(
                            "write `if let Some(c) = {root} {{ ... c.{field} ... }}`"
                        )),
                    CannotMoveCause::SafeAccessMoveSelf { root, method } => d
                        .with_label(format!("`{root}` may be `None`"))
                        .with_help(format!(
                            "write `if let Some(f) = move {root} {{ f.{method}() }}`"
                        )),
                    CannotMoveCause::ForBinding => d.with_label("`for` only reads"),
                    CannotMoveCause::ForIterable { place } => {
                        let d = d.with_label("`for` only reads");
                        match place {
                            Some(p) => {
                                d.with_help(format!("write `while let Some({name}) = {p}.pop()`"))
                            }
                            None => d,
                        }
                    }
                    CannotMoveCause::ForIterableOnly => {
                        d.with_label("`for` only reads").with_help("delete `move`")
                    }
                    CannotMoveCause::Capture => d
                        .with_label("a closure keeps its captured values for the next call")
                        .with_help("take it as a `move` parameter"),
                }
            }
            DiagnosticKind::MutParamEmptyAtExit {
                name,
                at,
                moved_path,
                moved_at,
            } => Diagnostic::coded(
                code,
                at,
                format!("`{name}` is a `mut` parameter, and it may be empty at this exit"),
            )
            .with_label(format!("the caller gets `{name}` back here"))
            .with_secondary(moved_at, format!("`{moved_path}` moved here"))
            .with_help(format!("set `{name}` again before this exit")),
            DiagnosticKind::Overlap {
                name,
                reached,
                at,
                earlier,
                earlier_kind,
            } => {
                let secondary = match earlier_kind {
                    OverlapEarlier::HeldRead => {
                        format!("the call reads `{name}` for its whole run")
                    }
                    OverlapEarlier::ReadBinding { binding } => {
                        format!("`{binding}` reads `{name}` in this block")
                    }
                    OverlapEarlier::Take { index_overlap } => {
                        if index_overlap {
                            format!("this also reaches `{name}`, and the indexes can match")
                        } else {
                            format!("this also reaches `{name}`")
                        }
                    }
                    OverlapEarlier::Guard => {
                        "this guard runs before the arm is chosen".to_string()
                    }
                };
                Diagnostic::coded(
                    code,
                    at,
                    format!("`{name}` is in use here, and this also reaches it"),
                )
                .with_label(format!("this reaches `{reached}`"))
                .with_secondary(earlier, secondary)
            }
            DiagnosticKind::MoveOnlyNeedsCopy { ty, at, reason } => {
                let d =
                    Diagnostic::coded(code, at, format!("`{ty}` is move-only, and this needs a copy"));
                match reason {
                    MoveOnlyReason::ToAny => {
                        d.with_label("`any` can hold only a value that can be copied")
                    }
                    MoveOnlyReason::PlainParam { param, owner, help } => {
                        let d = d.with_label(format!(
                            "`{param}` of `{owner}` can be copied, and `{ty}` cannot"
                        ));
                        match help {
                            PlainParamHelp::AddNoCopy {
                                param,
                                owner,
                                bounds,
                            } => {
                                let bound = if bounds.is_empty() {
                                    "NoCopy".to_string()
                                } else {
                                    format!("{} & NoCopy", bounds.join(" & "))
                                };
                                d.with_help(format!(
                                    "write `{param}: {bound}` if `{owner}` never copies a `{param}`"
                                ))
                            }
                            PlainParamHelp::None => d,
                        }
                    }
                    MoveOnlyReason::ExtendNeedsCopy { param } => {
                        d.with_label(format!("this method needs a `{param}` that can be copied"))
                    }
                    MoveOnlyReason::IterableMethod { help } => {
                        let d = d.with_label("this method needs a `Self` that can be copied");
                        match help {
                            Some(IterableMethodHelp::LetMut { name }) => d.with_help(format!(
                                "write `for x in move {name}` to consume it, or `while let x = {name}.next()` to keep it"
                            )),
                            Some(IterableMethodHelp::Let { name }) => {
                                d.with_help(format!("write `for x in move {name}` to consume it"))
                            }
                            Some(IterableMethodHelp::MutParam { name }) => {
                                d.with_help(format!("write `while let x = {name}.next()`"))
                            }
                            Some(IterableMethodHelp::Temporary) => {
                                d.with_help("use `for x in ...` to iterate over it")
                            }
                            None => d,
                        }
                    }
                    MoveOnlyReason::AssocType => d.with_label("an associated type can be copied"),
                    MoveOnlyReason::Slice => d
                        .with_label("a slice shares its elements")
                        .with_help("read each element by an index"),
                    MoveOnlyReason::ArrayFill { written } => {
                        d.with_label(format!("this would copy `{written}`"))
                    }
                    MoveOnlyReason::Dbg => d.with_label("`dbg` gives its value back"),
                    MoveOnlyReason::ClosureCapture => d
                        .with_label("a closure cannot capture a move-only value")
                        .with_help("pass it as a mut parameter"),
                }
            }
            DiagnosticKind::MoveSelfInRequirement { at } => Diagnostic::coded(
                code,
                at,
                "an interface requirement cannot take `move self`",
            )
            .with_label("`any` cannot hold a move-only value, so no call could run")
            .with_help("write this method on the type"),
            DiagnosticKind::NoCopyNotAllowed { at, reason } => {
                let d = Diagnostic::coded(code, at, "`NoCopy` has no meaning here");
                match reason {
                    NoCopyReason::ExtendStruct {
                        name,
                        already_marked,
                    } => {
                        let d = d.with_label(
                            "whether a type can be copied belongs to its declaration",
                        );
                        if already_marked {
                            d
                        } else {
                            d.with_help(format!(
                                "write `struct {name}: NoCopy` where `{name}` is declared"
                            ))
                        }
                    }
                    NoCopyReason::Enum => d
                        .with_label("only a struct takes this mark")
                        .with_help("an enum with a `NoCopy` payload is move-only with no mark"),
                    NoCopyReason::InterfaceInherit => {
                        d.with_label("`NoCopy` has no methods to inherit")
                    }
                    NoCopyReason::Any => d.with_label("`any` cannot hold a move-only value"),
                    NoCopyReason::Assoc => d.with_label("an associated type can be copied"),
                    NoCopyReason::InterfaceParam => {
                        d.with_label("an interface's parameter can be copied")
                    }
                }
            }
            DiagnosticKind::CannotDisplay {
                ty,
                at,
                is_param,
                can_extend,
            } => {
                let d = Diagnostic::coded(code, at, format!("`{ty}` cannot be shown as text"));
                if is_param {
                    d.with_label(format!("`{ty}` has no `Display` bound"))
                        .with_help(format!("add `{ty}: Display` to its bounds"))
                } else {
                    let d = d.with_label(format!("`{ty}` has no `Display` conformance"));
                    if can_extend {
                        d.with_help(format!("write `extend {ty}: Display` with `to_string`"))
                    } else {
                        d
                    }
                }
            }
            DiagnosticKind::NeedsParentheses { at, form } => match form {
                NeedsParenthesesForm::Mix {
                    outer,
                    inner,
                    two_shifts,
                } => {
                    let (message, label, secondary_prefix) = if inner.len() > 1 {
                        (
                            format!("`{outer}` and the operators on each side of it need parentheses"),
                            format!("this `{outer}` and the operators on each side can group in more than one way"),
                            "mixed with this",
                        )
                    } else if two_shifts {
                        (
                            "two shifts need parentheses".to_string(),
                            "two shifts can group in two ways".to_string(),
                            "shifted again after this",
                        )
                    } else {
                        let first = inner[0].0;
                        (
                            format!("`{outer}` and `{first}` need parentheses"),
                            format!("this `{outer}` and the `{first}` next to it can group in two ways"),
                            "mixed with this",
                        )
                    };
                    let mut d = Diagnostic::coded(code, at, message).with_label(label);
                    for (op, span) in inner {
                        d = d.with_secondary(span, format!("{secondary_prefix} `{op}`"));
                    }
                    d.with_help("add parentheses to show which runs first")
                }
                NeedsParenthesesForm::BetweenComparisons {
                    op,
                    left_cmp,
                    right_cmp,
                    detail,
                } => {
                    let label = match detail {
                        Some((lhs, rhs)) => {
                            format!("this `{op}` joins `{lhs}` and `{rhs}`, not the two comparisons")
                        }
                        None => format!("this `{op}` sits between two comparisons"),
                    };
                    let help = match op {
                        "&" => "add parentheses, or use `&&` to join two comparisons",
                        "|" => "add parentheses, or use `||` to join two comparisons",
                        "^" => "add parentheses, or use `!=` for exclusive or of two comparisons",
                        "<<" | ">>" => "add parentheses around the shift",
                        _ => unreachable!("only bitwise operators trigger BetweenComparisons"),
                    };
                    Diagnostic::coded(
                        code,
                        at,
                        format!("`{op}` between two comparisons needs parentheses"),
                    )
                    .with_label(label)
                    .with_secondary(left_cmp, "comparison here")
                    .with_secondary(right_cmp, "comparison here")
                    .with_help(help)
                }
            },
            DiagnosticKind::ShiftOutOfRange {
                at,
                amount,
                ty,
                max,
            } => Diagnostic::coded(
                code,
                at,
                format!("shift amount {amount} is out of range for `{ty}`"),
            )
            .with_label(format!("the amount must be from 0 to {max}")),
            DiagnosticKind::ProjectionInBinding { written, at, form } => {
                let (label, help) = match form {
                    ProjectionInBindingForm::TypeParam => (
                        "an associated type",
                        "a binding names a type or a type parameter, such as `T` in `<T, S: Iterator<Item = T>>`",
                    ),
                    ProjectionInBindingForm::AssocType => (
                        "an associated type of an associated type",
                        "a binding here names a type or one of this interface's associated types, such as `Item`",
                    ),
                };
                Diagnostic::coded(
                    code,
                    at,
                    format!("`{written}` cannot be used in a bound here"),
                )
                .with_label(label)
                .with_help(help)
            }
            DiagnosticKind::AssignToCapture {
                name,
                at,
                closure_at,
                method,
            } => {
                let label = match method {
                    Some(method) => format!("`{method}` changes `{name}`"),
                    None => "assigned here".to_string(),
                };
                Diagnostic::coded(
                    code,
                    at,
                    format!("`{name}` is captured by value; a closure cannot change it"),
                )
                .with_label(label)
                .with_secondary(closure_at, "captured by this closure")
                .with_help("pass it as a mut parameter, or return the new value from the closure")
            }
            DiagnosticKind::ClosureParamType { name, at } => Diagnostic::coded(
                code,
                at,
                format!("cannot tell the type of closure parameter `{name}`"),
            )
            .with_label(format!("nothing gives `{name}` a type here"))
            .with_help(format!("write the type: `({name}: ...) =>`")),
            DiagnosticKind::ClosureParamCount {
                got,
                expected_ty,
                want,
                at,
            } => {
                let word = if got == 1 { "parameter" } else { "parameters" };
                Diagnostic::coded(
                    code,
                    at,
                    format!("this closure takes {got} {word}, but `{expected_ty}` passes {want}"),
                )
                .with_label(format!("{got} {word}"))
                .with_help("name each parameter; use `_` for one the closure does not need")
            }
            DiagnosticKind::ClosureParamMode {
                index,
                actual,
                expected,
                expected_ty,
                at,
            } => {
                let mode_text = |m: ClosureMode| match m {
                    ClosureMode::Plain => "plain",
                    ClosureMode::Mut => "`mut`",
                    ClosureMode::Move => "`move`",
                };
                let help = match (actual, expected) {
                    (ClosureMode::Plain, ClosureMode::Mut) => "add `mut` before this parameter",
                    (ClosureMode::Plain, ClosureMode::Move) => "add `move` before this parameter",
                    (ClosureMode::Mut, ClosureMode::Plain) => "remove `mut` from this parameter",
                    (ClosureMode::Move, ClosureMode::Plain) => "remove `move` from this parameter",
                    (ClosureMode::Mut, ClosureMode::Move) => "change `mut` to `move`",
                    (ClosureMode::Move, ClosureMode::Mut) => "change `move` to `mut`",
                    (ClosureMode::Plain, ClosureMode::Plain)
                    | (ClosureMode::Mut, ClosureMode::Mut)
                    | (ClosureMode::Move, ClosureMode::Move) => "match the expected parameter mode",
                };
                Diagnostic::coded(
                    code,
                    at,
                    format!(
                        "parameter {index} of this closure is {}, but `{expected_ty}` expects a {} parameter",
                        mode_text(actual),
                        mode_text(expected),
                    ),
                )
                .with_label("mode does not match expected function type")
                .with_help(help)
            }
            DiagnosticKind::ForeignSyntax { form, at } => match form {
                ForeignSyntaxForm::Func => {
                    Diagnostic::coded(code, at, "Sisu declares a function with `fn`, not `func`")
                        .with_help("write `fn`")
                }
                ForeignSyntaxForm::Def => {
                    Diagnostic::coded(code, at, "Sisu declares a function with `fn`, not `def`")
                        .with_help("write `fn`")
                }
                ForeignSyntaxForm::Impl => {
                    Diagnostic::coded(code, at, "Sisu adds methods with `extend`, not `impl`")
                        .with_help("write `extend Type { ... }`, or `extend Type: Interface { ... }`")
                }
                ForeignSyntaxForm::Trait => Diagnostic::coded(
                    code,
                    at,
                    "Sisu declares an interface with `interface`, not `trait`",
                )
                .with_help("write `interface`"),
                ForeignSyntaxForm::Async => {
                    Diagnostic::coded(code, at, "Sisu has no `async` functions")
                        .with_help("write a plain `fn`")
                }
                ForeignSyntaxForm::ColonReturn => {
                    Diagnostic::coded(code, at, "Sisu writes return types with `->`, not `:`")
                        .with_help("write `-> Type`")
                }
                ForeignSyntaxForm::RefType { mutable: true } => {
                    Diagnostic::coded(code, at, "Sisu has no `&mut` reference types")
                        .with_help("use the type directly, or mark a parameter `mut` to change it")
                }
                ForeignSyntaxForm::RefType { mutable: false } => {
                    Diagnostic::coded(code, at, "Sisu has no `&` reference types")
                        .with_help("use the type directly, or mark a parameter `mut` to change it")
                }
                ForeignSyntaxForm::Elif => {
                    Diagnostic::coded(code, at, "Sisu writes `else if`, not `elif`")
                        .with_help("write `else if`")
                }
                ForeignSyntaxForm::StructBrace { name } => Diagnostic::coded(
                    code,
                    at,
                    "Sisu builds structs with `(` and `)`, not `{` and `}`",
                )
                .with_help(format!("write `{name}(field: value)`")),
                ForeignSyntaxForm::LogicalWord(LogicalWord::And) => {
                    Diagnostic::coded(code, at, "Sisu writes logical and as `&&`, not `and`")
                        .with_help("write `&&`")
                }
                ForeignSyntaxForm::LogicalWord(LogicalWord::Or) => {
                    Diagnostic::coded(code, at, "Sisu writes logical or as `||`, not `or`")
                        .with_help("write `||`")
                }
                ForeignSyntaxForm::LogicalWord(LogicalWord::Not) => {
                    Diagnostic::coded(code, at, "Sisu writes logical not as `!`, not `not`")
                        .with_help("write `!`")
                }
                ForeignSyntaxForm::IncDec { inc: true } => {
                    Diagnostic::coded(code, at, "Sisu has no `++`").with_help("write `x += 1`")
                }
                ForeignSyntaxForm::IncDec { inc: false } => {
                    Diagnostic::coded(code, at, "Sisu has no `--`").with_help("write `x -= 1`")
                }
                ForeignSyntaxForm::Ternary => {
                    Diagnostic::coded(code, at, "Sisu has no `? :` conditional operator")
                        .with_help("write `if condition { a } else { b }`")
                }
                ForeignSyntaxForm::Try => Diagnostic::coded(code, at, "Sisu has no `try`")
                    .with_help("handle `Option` and `Result` with `??`, `if let`, `let ... else` or `match`"),
                ForeignSyntaxForm::MacroBang { name } => {
                    let help = match name.as_str() {
                        "println" | "print" => "call `print(...)` without `!`",
                        "eprintln" | "eprint" => "call `eprint(...)` without `!`",
                        "panic" | "unreachable" => "call `panic(...)` without `!`",
                        "dbg" => "call `dbg(...)` without `!`",
                        "assert" => "call `assert(...)` without `!`",
                        "assert_eq" => "use `assert(a == b)`",
                        "assert_ne" => "use `assert(a != b)`",
                        "format" => "use string interpolation, such as `\"{x}\"`",
                        "vec" => "write an array literal, such as `[1, 2, 3]`",
                        _ => "write a function call or expression without `!`",
                    };
                    Diagnostic::coded(code, at, "Sisu has no macros").with_help(help)
                }
                ForeignSyntaxForm::PipeClosure => {
                    Diagnostic::coded(code, at, "Sisu writes closures with `=>`, not `|...|`")
                        .with_help("write `x => body`, `(x: Type) => body` or `() => body`")
                }
            },
            DiagnosticKind::BindingInIs {
                name,
                at,
                suggestion,
            } => {
                let help = match suggestion {
                    Some(Suggestion { name: variant, .. }) => format!(
                        "did you mean `{variant}`? Use `_` to ignore a value, or `if let` to bind it"
                    ),
                    None => "use `_` to ignore a value, or `if let` to bind it".to_string(),
                };
                Diagnostic::coded(code, at, format!("`is` cannot bind `{name}`")).with_help(help)
            }
            DiagnosticKind::LetChainOr { at } => Diagnostic::coded(
                code,
                at,
                "`||` cannot mix with `let` in a condition",
            )
            .with_help("put parentheses around `||` conditions, such as `(a || b)`"),
            DiagnosticKind::DotVariantNeedsEnum { form, at } => match form {
                DotVariantForm::Unknown {
                    name,
                    enums,
                    dot,
                    safe,
                } => {
                    let d =
                        Diagnostic::coded(code, at, format!("cannot infer an enum type for `.{name}`"));
                    match enums.as_slice() {
                        [only] => {
                            let replacement = format!("{only}.");
                            let msg = format!("write `{only}.{name}`");
                            let fix = Fix {
                                message: msg,
                                safe,
                                edits: vec![Edit {
                                    span: dot,
                                    replacement,
                                }],
                            };
                            d.with_help(format!("write `{only}.{name}`")).with_fix(fix)
                        }
                        [first, second, ..] => d.with_help(format!(
                            "write the enum name, such as `{first}.{name}` or `{second}.{name}`"
                        )),
                        [] => d.with_help(format!(
                            "write the enum name before `.`, such as `Enum.{name}`"
                        )),
                    }
                }
                DotVariantForm::NotEnum { name, expected } => Diagnostic::coded(
                    code,
                    at,
                    format!("expected `{expected}`, which is not an enum, for `.{name}`"),
                )
                .with_help(format!("write a value of type `{expected}`")),
                DotVariantForm::TypeArgs { fix } => {
                    let d = Diagnostic::coded(
                        code,
                        at,
                        "a `.Variant` expression takes no type arguments",
                    )
                    .with_help("remove the type arguments; the expected type gives them");
                    if fix {
                        d.with_fix(safe_fix("remove the type arguments", at, ""))
                    } else {
                        d
                    }
                }
            },
            DiagnosticKind::AttributeForm { at, kind } => match kind {
                AttributeFormKind::SameLine { next, gap, indent } => {
                    Diagnostic::coded(code, at, "attribute on the same line as what follows it")
                        .with_label(format!("`{next}` follows on this line"))
                        .with_help("put each attribute on its own line")
                        .with_fix(safe_fix(
                            "put a line break after the attribute",
                            gap,
                            &format!("\n{indent}"),
                        ))
                }
                AttributeFormKind::SameLineAttribute { gap, indent } => {
                    Diagnostic::coded(code, at, "attribute on the same line as what follows it")
                        .with_label("another attribute follows on this line")
                        .with_help("put each attribute on its own line")
                        .with_fix(safe_fix(
                            "put a line break after the attribute",
                            gap,
                            &format!("\n{indent}"),
                        ))
                }
                AttributeFormKind::EmptyParens => {
                    Diagnostic::coded(code, at, "empty `()` after an attribute")
                        .with_label("no arguments")
                        .with_help("remove the parentheses, or write the arguments inside them")
                        .with_fix(safe_fix("remove the parentheses", at, ""))
                }
                AttributeFormKind::SpaceAfterAt => {
                    Diagnostic::coded(code, at, "space after `@`")
                        .with_label("the name must touch `@`")
                        .with_fix(safe_fix("remove the space", at, ""))
                }
                AttributeFormKind::EqualsAfterLabel => {
                    Diagnostic::coded(code, at, "`=` between an argument's label and its value")
                        .with_label("`:` goes here")
                        .with_fix(safe_fix("replace `=` with `:`", at, ":"))
                }
            },
            DiagnosticKind::AttributeMisplaced { at, trailing } => {
                Diagnostic::coded(code, at, "attribute that marks no declaration")
                    .with_label(if trailing {
                        "nothing follows this attribute"
                    } else {
                        "attributes go above a declaration"
                    })
                    .with_help(
                        "move it above the function, struct or other declaration it is for, or remove it",
                    )
            }
            DiagnosticKind::AttributeArgument { at, kind } => match kind {
                AttributeArgumentKind::InterpolatedString => {
                    Diagnostic::coded(code, at, "interpolation in an attribute argument")
                        .with_label("not a plain string")
                        .with_help(
                            r"an attribute argument is a plain string; escape braces as `\{` and `\}`",
                        )
                }
                AttributeArgumentKind::NotLiteral => {
                    Diagnostic::coded(code, at, "attribute argument that is not a literal")
                        .with_label("not a literal")
                        .with_help(
                            "an attribute argument is a string, an integer, `true` or `false`",
                        )
                }
                AttributeArgumentKind::TakesNoArguments { attr } => Diagnostic::coded(
                    code,
                    at,
                    format!("`@{attr}` takes no arguments"),
                )
                .with_label("takes no arguments")
                .with_fix(safe_fix("remove the arguments", at, "")),
                AttributeArgumentKind::MissingLabel { only_label, fix } => {
                    let mut d = Diagnostic::coded(code, at, "argument without a label")
                        .with_label("no label");
                    if let Some(label) = only_label {
                        d = d.with_help(format!(
                            "each argument has a label; this one is `{label}`"
                        ));
                        if fix {
                            d = d.with_fix(safe_fix(
                                &format!("add the label `{label}:`"),
                                Span::new(at.start(), at.start()),
                                &format!("{label}: "),
                            ));
                        }
                    }
                    d
                }
                AttributeArgumentKind::UnknownLabel {
                    attr,
                    label,
                    similar,
                } => {
                    let mut d = Diagnostic::coded(
                        code,
                        at,
                        format!("`@{attr}` has no argument `{label}`"),
                    )
                    .with_label("unknown label");
                    if let Some(similar) = similar {
                        d = d.with_help(format!(
                            "an argument with a similar name exists: `{similar}`"
                        ));
                    }
                    d
                }
                AttributeArgumentKind::MissingReason { attr, label } => {
                    let help = if label == "reason" {
                        "give a reason that says what to use instead".to_string()
                    } else {
                        format!("give `{label}`")
                    };
                    Diagnostic::coded(code, at, format!("`@{attr}` needs `{label}`"))
                        .with_label(format!("no `{label}`"))
                        .with_help(help)
                }
                AttributeArgumentKind::IntOutOfRange { label, min, max } => Diagnostic::coded(
                    code,
                    at,
                    format!("`{label}` must be between {min} and {max}"),
                )
                .with_label("out of range")
                .with_help(format!("use a value from {min} to {max}")),
                AttributeArgumentKind::EmptyString { label } => {
                    let message = if label == "reason" {
                        "the reason is empty".to_string()
                    } else {
                        format!("`{label}` is empty")
                    };
                    let help = match label {
                        "reason" => "give a reason that says what to use instead",
                        "panic" => "give text that the panic message must contain",
                        "skip" => "give a short reason why the test is skipped",
                        _ => "give a non-empty value",
                    };
                    Diagnostic::coded(code, at, message)
                        .with_label("empty")
                        .with_help(help)
                }
                AttributeArgumentKind::LineBreakInString { label } => {
                    let (message, help) = if label == "reason" {
                        (
                            "the reason is more than one line".to_string(),
                            "keep it to one line; it is printed in a one-line warning",
                        )
                    } else {
                        (
                            format!("`{label}` is more than one line"),
                            "keep it to one line",
                        )
                    };
                    Diagnostic::coded(code, at, message)
                        .with_label("holds a line break")
                        .with_help(help)
                }
                AttributeArgumentKind::ControlCharInString { label } => {
                    let (message, help) = if label == "reason" {
                        (
                            "the reason holds a control character".to_string(),
                            "write only printable text; the reason is printed to the terminal",
                        )
                    } else {
                        (
                            format!("`{label}` holds a control character"),
                            "write only printable text",
                        )
                    };
                    Diagnostic::coded(code, at, message)
                        .with_label("control character")
                        .with_help(help)
                }
                AttributeArgumentKind::LabelTwice { label, first } => {
                    Diagnostic::coded(code, at, format!("`{label}` given twice"))
                        .with_label("given again here")
                        .with_secondary(first, "first here")
                        .with_help(format!("remove one of the `{label}` arguments"))
                }
                AttributeArgumentKind::WrongKind {
                    label,
                    expected,
                    found,
                } => Diagnostic::coded(code, at, format!("`{label}` takes {expected}"))
                    .with_label(found),
            },
            DiagnosticKind::UnknownAttribute { name, at, help } => {
                let help = match help {
                    UnknownAttributeHelp::Dotted => "names with a dot are kept for later".to_string(),
                    UnknownAttributeHelp::Similar(similar) => {
                        format!("an attribute with a similar name exists: `@{similar}`")
                    }
                    UnknownAttributeHelp::List(list) => {
                        format!("the attributes are {}", join_items(&list, "and"))
                    }
                };
                Diagnostic::coded(code, at, format!("cannot find attribute `@{name}`"))
                    .with_label("no attribute has this name")
                    .with_help(help)
            }
            DiagnosticKind::AttributeNotAllowed {
                attr,
                target,
                bare_target,
                at,
                decl,
                allowed,
            } => {
                let help = format!("`@{attr}` goes on {}", join_items(&allowed, "or"));
                Diagnostic::coded(code, at, format!("`@{attr}` cannot go on {target}"))
                    .with_label(format!("on {target}"))
                    .with_secondary(decl, format!("this {bare_target}"))
                    .with_help(help)
            }
            DiagnosticKind::AttributeTwice {
                attr,
                decl,
                at,
                first,
                remove,
            } => {
                let d = Diagnostic::coded(code, at, format!("`@{attr}` is already on `{decl}`"))
                    .with_label("written again here")
                    .with_secondary(first, "first here");
                match remove {
                    Some(span) => d.with_fix(safe_fix("remove the duplicate attribute", span, "")),
                    None => d.with_help("remove one of the attributes"),
                }
            }
            DiagnosticKind::AttributeConflict {
                first_name,
                second_name,
                decl,
                at,
                first,
            } => Diagnostic::coded(
                code,
                at,
                format!("`@{first_name}` and `@{second_name}` cannot both be on `{decl}`"),
            )
            .with_label(format!("conflicts with `@{first_name}`"))
            .with_secondary(first, format!("`@{first_name}` is here"))
            .with_help("keep one of them"),
            DiagnosticKind::TestOnMain { at, attr } => {
                Diagnostic::coded(code, at, "`main` cannot carry `@test`")
                    .with_label("program entry point")
                    .with_secondary(attr, "marked as a test here")
                    .with_help("move the test into a separate `@test` function")
            }
            DiagnosticKind::TestSignature { at, attr, form } => {
                let (message, label, help) = match form {
                    TestForm::TypeParams => (
                        "a `@test` function takes no type parameters",
                        "type parameters not allowed",
                        "call a generic helper function from a non-generic `@test` function",
                    ),
                    TestForm::Params => (
                        "a `@test` function takes no parameters",
                        "parameters not allowed",
                        "remove the parameters or move the logic into a helper function",
                    ),
                    TestForm::ReturnType => (
                        "a `@test` function must return `unit`",
                        "expected `unit`",
                        "remove the return type",
                    ),
                };
                Diagnostic::coded(code, at, message)
                    .with_label(label)
                    .with_secondary(attr, "marked as a test here")
                    .with_help(help)
            }
            DiagnosticKind::CallToTest {
                name,
                at,
                defined,
            } => Diagnostic::coded(code, at, format!("cannot call `@test` function `{name}`"))
                .with_label("test function")
                .with_secondary(defined, "defined as a test here")
                .with_help("move the shared logic into a normal helper function"),
            DiagnosticKind::Deprecated {
                kind,
                name,
                reason,
                at,
                attr,
            } => Diagnostic::coded(code, at, format!("{kind} `{name}` is deprecated: {reason}"))
                .with_label("used here")
                .with_secondary(attr, "deprecated here"),
            DiagnosticKind::CannotBeAny {
                interface,
                owner,
                reason,
                at,
            } => {
                let inherited = owner.map(|owner| format!("it inherits `{owner}`"));
                let why = match (reason, inherited) {
                    (NotAny::TakesSelf { method }, None) => {
                        format!("`{method}` takes another `Self`")
                    }
                    (NotAny::TakesSelf { method }, Some(inherits)) => {
                        format!("{inherits}, whose `{method}` takes another `Self`")
                    }
                    (NotAny::Returns { method, ret }, None) => {
                        format!("`{method}` returns `{ret}`")
                    }
                    (NotAny::Returns { method, ret }, Some(inherits)) => {
                        format!("{inherits}, whose `{method}` returns `{ret}`")
                    }
                    (NotAny::Generic { method }, None) => format!("`{method}` is generic"),
                    (NotAny::Generic { method }, Some(inherits)) => {
                        format!("{inherits}, whose `{method}` is generic")
                    }
                    (NotAny::Assoc { owner, assoc }, None) => {
                        format!("`{owner}` has an associated type, `{assoc}`")
                    }
                    (NotAny::Assoc { assoc, .. }, Some(inherits)) => {
                        format!("{inherits}, which has an associated type, `{assoc}`")
                    }
                    (NotAny::InheritsSelf { inherited }, _) => {
                        format!("it inherits `{inherited}`, whose arguments name `Self`")
                    }
                };
                Diagnostic::coded(
                    code,
                    at,
                    format!("`{interface}` cannot be used as `any {interface}`: {why}"),
                )
                .with_label("used after `any` here")
                .with_help(format!("use a type parameter: `T: {interface}`"))
            }
            DiagnosticKind::TooManyInstances {
                name,
                at,
                count,
                limit,
                kind,
            } => {
                let (message, label) = match kind {
                    InstanceLimit::Instances => (
                        format!(
                            "the generic items of this program have more than {} instances",
                            thousands(limit)
                        ),
                        format!("`{name}` has the most so far: {}", instances(count)),
                    ),
                    InstanceLimit::ArrayTypes => (
                        format!(
                            "the generic items of this program make more than {} array types",
                            thousands(limit)
                        ),
                        format!("`{name}` makes the most so far: {}", array_types(count)),
                    ),
                    InstanceLimit::Expansion => (
                        format!(
                            "the generic items of this program pass the expansion limit of {} units",
                            thousands(limit)
                        ),
                        format!("`{name}` uses the most so far: {}", units(count)),
                    ),
                };
                Diagnostic::coded(code, at, message)
                    .with_label(label)
                    .with_help(
                        "use fewer different type arguments, or move shared work into a non-generic item",
                    )
            }
            DiagnosticKind::InheritedArgument {
                arg,
                interface,
                at,
                form,
            } => {
                let help = match form {
                    InheritedArgumentForm::BuiltParam => format!(
                        "write a type parameter of `{interface}` alone, or a type with no type \
                         parameter. With arguments built from type parameters, the inherited \
                         interfaces of a bound can double at each level of inheritance."
                    ),
                    InheritedArgumentForm::Assoc => {
                        "write a concrete type with no associated type. An argument of an \
                         inherited interface cannot hold an associated type, also through a type \
                         alias."
                            .to_owned()
                    }
                    InheritedArgumentForm::AssocGeneric => format!(
                        "write a type parameter of `{interface}` alone, or a concrete type with no \
                         associated type. An argument of an inherited interface cannot hold an \
                         associated type, also through a type alias."
                    ),
                };
                Diagnostic::coded(
                    code,
                    at,
                    format!("`{arg}` cannot be an argument of an inherited interface"),
                )
                .with_help(help)
            }
            DiagnosticKind::InheritedRequirement {
                name,
                interface,
                owner,
                at,
                first,
                assoc,
            } => Diagnostic::coded(
                code,
                at,
                format!(
                    "`{name}` is already {} of `{owner}`, which `{interface}` inherits",
                    if assoc {
                        "an associated type"
                    } else {
                        "a requirement"
                    }
                ),
            )
            .with_secondary(first, "first declared here"),
            DiagnosticKind::SelfNotFirst { at } => {
                Diagnostic::coded(code, at, "`self` is only the first parameter of a method")
            }
            DiagnosticKind::AssignToExpression { at, range } => match range {
                Some(range) => range.diagnostic(code, at),
                None => Diagnostic::coded(code, at, "cannot assign to this expression"),
            },
            DiagnosticKind::PushToTemporary {
                at,
                range: None,
                method,
            } => {
                let message = match method {
                    Some(method) => format!("cannot call `{method}` on a temporary value"),
                    None => "cannot push to a temporary value".to_string(),
                };
                Diagnostic::coded(code, at, message)
                    .with_label("this value is not stored in a variable")
                    .with_help("store it in a `let mut` variable first")
            }
            DiagnosticKind::PushToTemporary {
                at,
                range: Some(range),
                method,
            } => {
                let message = match method {
                    Some(method) => format!("cannot call `{method}` on a temporary value"),
                    None => "cannot push to a temporary value".to_string(),
                };
                let d = Diagnostic::coded(code, at, message)
                    .with_label("a range index gives a new value");
                match range {
                    RangePush::Slice(range) => {
                        let tail = match method {
                            Some(m) if m.as_str() == "pop" => "t.pop()".to_string(),
                            Some(m) => format!("t.{m}(...)"),
                            None => "t.push(...)".to_string(),
                        };
                        let help = match range {
                            Some(range) => format!(
                                "keep the slice in a variable first: `let mut t = {range}`, then `{tail}`"
                            ),
                            None => format!(
                                "keep the slice in a `let mut` variable first, then call `{tail}`"
                            ),
                        };
                        d.with_help(help)
                    }
                    RangePush::Element(target) => match target.help() {
                        Some(help) => d.with_help(help),
                        None => d,
                    },
                }
            }
            DiagnosticKind::RangeOutsideFor { at, form } => form.diagnostic(code, at),
            DiagnosticKind::EqualityChain { at, with_is } => {
                if with_is {
                    Diagnostic::coded(code, at, "`is` does not chain with comparisons or equality")
                        .with_help("add parentheses")
                } else {
                    Diagnostic::coded(code, at, "`==` and `!=` do not chain")
                        .with_help("join the comparisons with `&&`")
                }
            }
            DiagnosticKind::ComparisonDirection { at } => {
                Diagnostic::coded(code, at, "a comparison chain must go in one direction")
            }
            DiagnosticKind::BuiltInName { name, at, kind } => {
                let tail = if matches!(kind, BuiltIn::Keyword) {
                    "; a variant cannot take its name"
                } else {
                    ""
                };
                Diagnostic::coded(code, at, format!("`{name}` {}{tail}", kind.phrase()))
            }
            DiagnosticKind::NeverConstructed { name, at, cause } => match cause {
                Unbuilt::Chain {
                    links,
                    first_struct,
                } => {
                    let (shown, more) = cycle_shown(&links);
                    let mut parts: Vec<_> = (shown.iter())
                        .map(|(holder, held)| format!("`{holder}` holds a `{held}`"))
                        .collect();
                    if more > 0 {
                        parts.push(format!("{more} more"));
                    }
                    let chain = parts.join(", and ");
                    let d =
                        Diagnostic::coded(code, at, format!("no value of `{name}` can be built"))
                            .with_label(chain);
                    match first_struct {
                        Some(s) => d.with_help(format!(
                            "a field of type `{s}?`, or an enum with a variant that holds no `{s}`, ends the chain"
                        )),
                        None => d,
                    }
                }
            },
            DiagnosticKind::NoMain => {
                Diagnostic::coded(code, Span::new(0, 0), "no `main` function")
            }
            DiagnosticKind::MainSignature {
                at,
                form: MainForm::Signature { ret_wrong },
            } => {
                let d = Diagnostic::coded(
                    code,
                    at,
                    "`main` takes no parameters, or one `[string]`, and returns `unit` (which may be left out) or `unit | E`",
                );
                if ret_wrong {
                    d.with_help("`fn main() -> unit | E`")
                } else {
                    d
                }
            }
            DiagnosticKind::MainSignature {
                at,
                form: MainForm::TypeParams { remove },
            } => {
                let d = Diagnostic::coded(code, at, "`main` takes no type parameters");
                match remove {
                    Some(span) => d.with_fix(Fix {
                        message: "remove the type parameters".to_string(),
                        safe: true,
                        edits: vec![Edit {
                            span,
                            replacement: String::new(),
                        }],
                    }),
                    None => d,
                }
            }
            DiagnosticKind::UnknownType { name, at, form } => match form {
                UnknownForm::Name { suggestion } => {
                    let help = if suggestion.is_none() {
                        foreign_type_help(&name).unwrap_or(
                            "the types are number types, `bool`, `char`, `string`, `unit`, enums, structs and arrays such as `[i64]`",
                        )
                    } else {
                        "the types are number types, `bool`, `char`, `string`, `unit`, enums, structs and arrays such as `[i64]`"
                    };
                    similar(
                        Diagnostic::coded(code, at, format!("cannot find type `{name}`"))
                            .with_help(help),
                        at,
                        suggestion,
                    )
                }
                UnknownForm::NoAssociated { base, add } => {
                    let d = Diagnostic::coded(
                        code,
                        at,
                        format!("`{base}` has no associated type `{name}`"),
                    );
                    match add {
                        Some(add) => d.with_help(add.help()),
                        None => d,
                    }
                }
                UnknownForm::OfAssociatedInAlias { written, base } => Diagnostic::coded(
                    code,
                    at,
                    format!("a type alias cannot name `{written}`"),
                )
                .with_help(format!(
                    "give the alias a parameter that stands for `{base}`"
                )),
                UnknownForm::ConcreteBase { own } => {
                    let d = Diagnostic::coded(
                        code,
                        at,
                        "an associated type is written through a type parameter, as `S.Item` for `S: Source`",
                    );
                    if own {
                        d.with_help(format!("write `{name}`"))
                    } else {
                        d
                    }
                }
                UnknownForm::ChoiceNamesItself { shadows } => Diagnostic::coded(
                    code,
                    at,
                    format!("an associated type's choice cannot name `{name}`"),
                )
                .with_help(if shadows {
                    format!("`{name}` also names a type, which this associated type hides: rename one of them")
                } else {
                    "write the type itself".to_string()
                }),
                UnknownForm::ChoiceLoops => Diagnostic::coded(
                    code,
                    at,
                    format!("the associated type `{name}` needs itself to find its type"),
                )
                .with_help("write a choice that does not lead back to the same associated type"),
                UnknownForm::ChoiceTooDeep => Diagnostic::coded(
                    code,
                    at,
                    format!("the associated type `{name}` needs more than {CHOICE_DEPTH_LIMIT} steps to find its type"),
                )
                .with_help("write a choice that gives its type in fewer steps, or that does not grow its types"),
                UnknownForm::BoundsLoop { base } => Diagnostic::coded(
                    code,
                    at,
                    format!("`{base}.{name}` is not known here: a bound of `{base}` waits for this bound"),
                )
                .with_help("write one of the bounds that wait for each other without an associated type"),
            },
            DiagnosticKind::BodyHasNoValue {
                function,
                want,
                at,
                tail,
            } => {
                let d = Diagnostic::coded(
                    code,
                    at,
                    format!("function `{function}` must return `{want}`, but its body has no value"),
                );
                match tail {
                    Some((span, cause)) if let Some(text) = cause.reason() => {
                        let d = d.with_secondary(span, text);
                        match cause {
                            NoValueCause::NoElse { .. } | NoValueCause::UnitIf { .. } => d.with_help(format!(
                                "add an `else`, and make each branch give {} `{want}`",
                                indefinite(&want)
                            )),
                            _ => d,
                        }
                    }
                    _ => d,
                }
            }
            DiagnosticKind::Mismatch {
                want,
                got,
                at,
                origin,
                fix,
                optional_unwrap,
                layers,
                same_iterator_name,
            } => {
                let want = want.text();
                let mut d =
                    Diagnostic::coded(code, at, format!("expected {want}, found `{got}`"));
                // A rule labels the mistake. No diagnostic points into the prelude, so a fact
                // there is a note.
                let (not_int_help, negated_is_fix) = match &origin {
                    Some(MismatchOrigin::LogicalNot { help }) => (help.clone(), None),
                    Some(MismatchOrigin::NegatedIs { open, close }) => (
                        Some(
                            "`!` binds tighter than `is`; wrap the `is` expression in parentheses"
                                .to_string(),
                        ),
                        Some(Fix {
                            message: "wrap the `is` expression in parentheses".to_string(),
                            safe: true,
                            edits: vec![
                                Edit {
                                    span: *open,
                                    replacement: "(".to_string(),
                                },
                                Edit {
                                    span: *close,
                                    replacement: ")".to_string(),
                                },
                            ],
                        }),
                    ),
                    _ => (None, None),
                };
                d = match origin.map(|origin| origin.text(&want)) {
                    Some((None, text)) => d.with_label(text),
                    Some((Some(at), text)) if at.in_prelude() => d.with_note(text),
                    Some((Some(at), text)) => d
                        .with_label(format!("found `{got}`"))
                        .with_secondary(at, text),
                    None => d,
                };
                if let Some(help) = not_int_help.as_deref() {
                    d = d.with_help(help);
                }
                if let Some(neg_fix) = negated_is_fix {
                    d = d.with_fix(neg_fix);
                }
                match optional_unwrap {
                    OptionalUnwrap::Conversion => {
                        d = d.with_help(
                            "a conversion that can fail gives an optional: give a default with `??`, or unwrap it with `if let`",
                        );
                    }
                    OptionalUnwrap::Plain => {
                        d = d.with_help(
                            "unwrap the optional with `??`, `if let`, or `let ... else`",
                        );
                    }
                    OptionalUnwrap::None => {}
                }
                if layers {
                    d = d.with_help(
                        "a value converts through one `?` only: wrap it in `Some(...)` for each further layer",
                    );
                }
                if same_iterator_name {
                    d = d.with_help(
                        "each iterator method returns its own type, so one variable cannot hold both",
                    );
                }
                match fix {
                    Some(MismatchFix::Convert(text)) => {
                        d.with_help(format!("if the types are right, convert it with `{text}`"))
                    }
                    Some(MismatchFix::WrapInClosure(text)) => {
                        d.with_help(format!("wrap it in a closure: {text}"))
                    }
                    Some(MismatchFix::PassUp(Some(text))) => {
                        d.with_help(format!("pass the failure up with `?`: `{text}`"))
                    }
                    Some(MismatchFix::PassUp(None)) => {
                        d.with_help("pass the failure up with `?`")
                    }
                    Some(MismatchFix::Interpolate { lhs, rhs }) => {
                        // The text between the operands goes, with a literal's quote beside it;
                        // any other operand is wrapped in braces, and the outer ones get quotes.
                        let (start, close) = if lhs.literal {
                            (lhs.span.end() - 1, "")
                        } else {
                            (lhs.span.end(), "}")
                        };
                        let (end, open) = if rhs.literal {
                            (rhs.span.start() + 1, "")
                        } else {
                            (rhs.span.start(), "{")
                        };
                        let mut edits = vec![Edit {
                            span: Span::new(start, end),
                            replacement: format!("{close}{open}"),
                        }];
                        if !lhs.literal {
                            edits.insert(
                                0,
                                Edit {
                                    span: Span::new(lhs.span.start(), lhs.span.start()),
                                    replacement: "\"{".to_string(),
                                },
                            );
                        }
                        if !rhs.literal {
                            edits.push(Edit {
                                span: Span::new(rhs.span.end(), rhs.span.end()),
                                replacement: "}\"".to_string(),
                            });
                        }
                        d.with_fix(Fix {
                            message: "use interpolation".to_string(),
                            safe: false,
                            edits,
                        })
                    }
                    // The call's name and parentheses become the literal's quote and brace.
                    Some(MismatchFix::InterpolateCall { call, arg }) => d.with_fix(Fix {
                        message: "use interpolation".to_string(),
                        safe: false,
                        edits: vec![
                            Edit {
                                span: Span::new(call.start(), arg.start()),
                                replacement: "\"{".to_string(),
                            },
                            Edit {
                                span: Span::new(arg.end(), call.end()),
                                replacement: "}\"".to_string(),
                            },
                        ],
                    }),
                    Some(MismatchFix::Wrap { wrapper, value }) => d.with_fix(Fix {
                        message: format!(
                            "a value gets only one wrapper: if the types are right, wrap it in `{wrapper}(...)`"
                        ),
                        safe: false,
                        edits: vec![
                            Edit {
                                span: Span::new(value.start(), value.start()),
                                replacement: format!("{wrapper}("),
                            },
                            Edit {
                                span: Span::new(value.end(), value.end()),
                                replacement: ")".to_string(),
                            },
                        ],
                    }),
                    Some(MismatchFix::WrapInString(value)) => d.with_fix(Fix {
                        message: "use interpolation".to_string(),
                        safe: true,
                        edits: vec![
                            Edit {
                                span: Span::new(value.start(), value.start()),
                                replacement: "\"{".to_string(),
                            },
                            Edit {
                                span: Span::new(value.end(), value.end()),
                                replacement: "}\"".to_string(),
                            },
                        ],
                    }),
                    None => d,
                }
            }
            DiagnosticKind::JoinMismatch {
                form,
                head,
                groups,
                parts,
                uses,
                integer_literal,
                interfaces,
                fix,
                same_iterator_name,
            } => {
                let mut d = Diagnostic::coded(code, head, form.headline());
                // The labels follow the source: a report is the same in each order of members.
                let mut labels: Vec<(Span, String)> = (groups.into_iter())
                    .flat_map(|(ty, leaves)| {
                        leaves.into_iter().map(move |leaf| (leaf, format!("`{ty}`")))
                    })
                    .collect();
                if let JoinFormName::Call(param) = &form {
                    labels.extend(parts.into_iter().map(|(at, ty)| {
                        (
                            at,
                            format!("this argument gives `{param}` the type `{ty}`"),
                        )
                    }));
                }
                labels.extend(
                    uses.into_iter()
                        .map(|(at, ty)| (at, format!("this use makes it `{ty}`"))),
                );
                if let Some(at) = integer_literal {
                    labels.push((at, "this is an integer".to_string()));
                }
                labels.sort_by_key(|(at, _)| (at.start(), at.end()));
                for (at, text) in labels {
                    d = d.with_secondary(at, text);
                }
                // At a `let` the fix says it: the help is for any other place.
                if !interfaces.is_empty() && !matches!(fix, Some(JoinFix::Declare { .. })) {
                    let each: Vec<String> =
                        interfaces.iter().map(|name| format!("any {name}")).collect();
                    d = d.with_help(match each.as_slice() {
                        [one] => {
                            format!("the values have no shared type; `{one}` holds each of them")
                        }
                        _ => format!(
                            "the values have no shared type; each of {} holds each of them",
                            listed(&each, "and")
                        ),
                    });
                }
                if same_iterator_name {
                    d = d.with_help(
                        "each iterator method returns its own type, so one variable cannot hold both",
                    );
                }
                match fix {
                    Some(JoinFix::Convert(text)) => {
                        d.with_help(format!("if the types are right, convert it with `{text}`"))
                    }
                    Some(JoinFix::Declare { name, ty }) => d.with_fix(Fix {
                        message: format!("if the values should share the type `{ty}`, write it"),
                        safe: false,
                        edits: vec![Edit {
                            span: Span::new(name.end(), name.end()),
                            replacement: format!(": {ty}"),
                        }],
                    }),
                    Some(JoinFix::FloatLiteral { at, ty, text }) => d.with_fix(Fix {
                        message: format!("if this should be an `{ty}`, write `{text}`"),
                        safe: false,
                        edits: vec![Edit {
                            span: at,
                            replacement: text,
                        }],
                    }),
                    None => d,
                }
            }
            DiagnosticKind::UsesDisagree {
                name,
                at,
                ty,
                mut others,
            } => {
                let mut d = Diagnostic::coded(
                    code,
                    at,
                    format!("the uses of `{name}` give it different types"),
                )
                .with_label(format!("this use makes it `{ty}`"));
                others.sort_by_key(|(span, _)| (span.start(), span.end()));
                for (span, other) in others {
                    d = d.with_secondary(span, format!("this use makes it `{other}`"));
                }
                d
            }
            DiagnosticKind::TypeContainsItself { name, at } => {
                let message = match name {
                    Some(name) => format!("the type of `{name}` would contain itself"),
                    None => "a type cannot contain itself".to_string(),
                };
                Diagnostic::coded(code, at, message)
            }
            DiagnosticKind::BindingNotFound {
                name,
                at,
                suggestion,
                wrap,
            } => {
                let no_suggestion = suggestion.is_none();
                let d = similar_label(
                    Diagnostic::coded(code, at, format!("cannot find binding `{name}`")),
                    at,
                    suggestion,
                    wrap,
                );
                if no_suggestion && matches!(name.as_str(), "null" | "nil") {
                    d.with_help(format!(
                        "Sisu has no `{name}`; use `None` for an empty optional"
                    ))
                } else {
                    d
                }
            }
            DiagnosticKind::DefinedTwice {
                kind,
                name,
                at,
                first,
                help,
            } => {
                let (message, span) = match first {
                    Earlier::At {
                        span,
                        kind: first,
                        owner,
                    } if first != kind => {
                        let owner = owner.map_or_else(String::new, |c| format!(" of `{c}`"));
                        let (article, word) = (first.article(), first.word());
                        (format!("`{name}` is already {article} {word}{owner}"), Some(span))
                    }
                    Earlier::At { span, .. } => {
                        (format!("{} `{name}` is defined twice", kind.word()), Some(span))
                    }
                    Earlier::BuiltIn => (format!("`{name}` is a built-in function"), None),
                    Earlier::Prelude => (
                        format!("{} `{name}` is already defined in the prelude", kind.word()),
                        None,
                    ),
                };
                let d = Diagnostic::coded(code, at, message);
                let d = match span {
                    Some(span) => d.with_secondary(span, "first defined here"),
                    None => d,
                };
                match help {
                    Some(DefinedTwiceHelp::ExtensionHeadClash) => d.with_help(
                        "shared extension names must match interface arguments and bind one associated type to distinct outer types",
                    ),
                    None => d,
                }
            }
            DiagnosticKind::ForNeedsArray {
                found,
                at,
                from_zero,
            } => {
                let d = Diagnostic::coded(code, at, format!("`{found}` is not iterable")).with_help(
                    "`for` takes an array, a range, or a value that conforms to `Iterable`",
                );
                if from_zero {
                    d.with_fix(Fix {
                        message: "use a range that starts at `0`".to_owned(),
                        safe: false,
                        edits: vec![Edit {
                            span: Span::new(at.start(), at.start()),
                            replacement: "0..".to_owned(),
                        }],
                    })
                } else {
                    d
                }
            }
            DiagnosticKind::ReturnNeedsValue { want, at } => {
                Diagnostic::coded(code, at, format!("`return` needs a value of type `{want}`"))
            }
            DiagnosticKind::UnexpectedReturnValue { at, function } => {
                let d = Diagnostic::coded(code, at, "this function returns `unit`");
                match function {
                    Some(NoReturn {
                        name,
                        at,
                        written,
                        add,
                    }) => {
                        let d = match &written {
                            Some((at, shown)) => d.with_secondary(*at, declares(&name, Some(shown))),
                            None => d.with_secondary(at, declares(&name, None)),
                        };
                        match (add, written) {
                            (Some((_, ty)), Some((at, _))) => d.with_fix(Fix {
                                message: format!("replace the return type of `{name}` with `{ty}`"),
                                safe: false,
                                edits: vec![Edit {
                                    span: at,
                                    replacement: ty,
                                }],
                            }),
                            (Some((open, ty)), None) => d.with_fix(Fix {
                                message: format!("add `-> {ty}` to `{name}`"),
                                safe: false,
                                edits: vec![Edit {
                                    span: Span::new(open, open),
                                    replacement: format!("-> {ty} "),
                                }],
                            }),
                            (None, _) => d,
                        }
                    }
                    None => d,
                }
            }
            DiagnosticKind::JumpOutsideLoop {
                keyword,
                at,
                in_closure,
            } => {
                let d = Diagnostic::coded(code, at, format!("`{keyword}` outside a loop"));
                if in_closure {
                    d.with_note("a closure's body is not inside the loop around it")
                } else {
                    d
                }
            }
            DiagnosticKind::AlreadyDeclared { name, at, first } => Diagnostic::coded(
                code,
                at,
                format!("`{name}` is already declared in this scope"),
            )
            .with_secondary(first, "first declared here"),
            DiagnosticKind::IntegerDoesNotFit {
                text,
                ty,
                min,
                max,
                signed,
                at,
                use_at,
                extra_help,
            } => {
                let mut d = Diagnostic::coded(code, at, format!("`{text}` does not fit in `{ty}`"));
                if let Some(use_at) = use_at {
                    let article = if signed { "an" } else { "a" };
                    d = d.with_secondary(use_at, format!("this use makes it {article} `{ty}`"));
                }
                let mut help = format!("`{ty}` holds {min} to {max}");
                match extra_help {
                    Some(IntegerFitHelp::U64Holds) => help.push_str("; a `u64` holds it"),
                    Some(IntegerFitHelp::PatternValue(signed_val)) => {
                        let _ = write!(help, "; `{text}` as an `{ty}` is `{signed_val}`");
                    }
                    Some(IntegerFitHelp::Wrapping) => {
                        let _ = write!(
                            help,
                            "; `{ty}(wrapping: {text})` gives the `{ty}` with these bits"
                        );
                    }
                    None => {}
                }
                d.with_help(help)
            }
            DiagnosticKind::NotExactlyF64 {
                text,
                nearest,
                ty,
                at,
            } => Diagnostic::coded(code, at, format!("`{text}` is not exactly an `{ty}`")).with_fix(
                Fix {
                    message: format!("write `{nearest}`"),
                    safe: true,
                    edits: vec![Edit {
                        span: at,
                        replacement: nearest,
                    }],
                },
            ),
            DiagnosticKind::SelfOutsideMethod { at } => {
                Diagnostic::coded(code, at, "`self` is only available in a method")
            }
            DiagnosticKind::NegatedU8 {
                ty,
                max,
                at,
                help,
                use_at,
            } => {
                let mut d = Diagnostic::coded(code, at, format!("`{ty}` cannot be negative"));
                if let Some(use_at) = use_at {
                    d = d.with_secondary(use_at, format!("this use makes it a `{ty}`"));
                }
                match help {
                    NegatedHelp::Range => d.with_help(format!("`{ty}` holds 0 to {max}")),
                    NegatedHelp::ConvertSigned { operand, signed } => d.with_help(format!(
                        "convert it to a signed type first, such as `-{signed}({operand})`"
                    )),
                    NegatedHelp::ConvertU64 { operand } => d.with_help(format!(
                        "`i64({operand})` gives an `i64?`: convert it, then negate the value"
                    )),
                    NegatedHelp::None => d,
                }
            }
            DiagnosticKind::NoValue { at, cause } => {
                let message = cause
                    .reason()
                    .unwrap_or_else(|| "expression has no value".to_owned());
                let d = Diagnostic::coded(code, at, message);
                match cause {
                    NoValueCause::Never => d.with_label("never finishes"),
                    NoValueCause::NoElse { if_let, returning } => {
                        let form = if if_let { "if let" } else { "if" };
                        d.with_help(if returning {
                            format!(
                                "remove this `return`, or write `return` with no value inside the `{form}`"
                            )
                        } else {
                            "add an `else`, and make each branch give a value".to_owned()
                        })
                    }
                    NoValueCause::UnitIf { want, .. } => d.with_help(format!(
                        "add an `else`, and make each branch give {}",
                        want.map_or_else(|| "a value".to_owned(), |want| format!("`{want}`"))
                    )),
                    NoValueCause::Call {
                        name,
                        declared: Some((declared, written)),
                    } => d.with_secondary(declared, declares(&name, written.as_deref())),
                    NoValueCause::Plain | NoValueCause::Call { .. } => d,
                }
            }
            DiagnosticKind::BareBreak { at, valued } => Diagnostic::coded(
                code,
                at,
                "`break` has no value, but this `loop` gives one",
            )
            .with_secondary(valued, "this `break` gives the loop a value")
            .with_help("give every `break` of this `loop` a value, or none"),
            DiagnosticKind::NeverNone { value, at } => Diagnostic::coded(
                code,
                at,
                format!("{} is not optional, so it is never `None`", named(value)),
            ),
            DiagnosticKind::CannotCompare {
                left,
                right,
                at,
                functions,
            } => {
                if functions {
                    Diagnostic::coded(code, at, "functions cannot be compared")
                        .with_help("function values have no equality")
                } else {
                    Diagnostic::coded(code, at, format!("cannot compare `{left}` with `{right}`"))
                }
            }
            DiagnosticKind::CoalesceNotOptional { at, default } => {
                let d = Diagnostic::coded(code, at, "the left side of `??` is not optional");
                // The fix would also remove the reports of the default.
                match default {
                    Some(span) => d.with_fix(Fix {
                        message: "remove the `??` and its default".to_owned(),
                        safe: true,
                        edits: vec![Edit {
                            span,
                            replacement: String::new(),
                        }],
                    }),
                    None => d,
                }
            }
            DiagnosticKind::SafeAccessNotOptional { value, at, access } => {
                Diagnostic::coded(code, at, format!("{} is not optional", named(value))).with_fix(
                    Fix {
                        message: "replace `?.` with `.`".to_string(),
                        safe: true,
                        edits: vec![Edit {
                            span: access,
                            replacement: ".".to_string(),
                        }],
                    },
                )
            }
            DiagnosticKind::CannotInfer {
                literal,
                binding,
                at,
            } => {
                let (literal, example) = match (literal, binding) {
                    (Literal::None, name) => (
                        "None",
                        format!("let {}: ...? = None", name.as_deref().unwrap_or("x")),
                    ),
                    (Literal::EmptyArray, name) => (
                        "[]",
                        format!("let {}: [...] = []", name.as_deref().unwrap_or("xs")),
                    ),
                };
                Diagnostic::coded(code, at, format!("cannot infer the type of `{literal}`"))
                    .with_help(format!("write the type: `{example}`"))
            }
            DiagnosticKind::CannotInferAtUse {
                expr,
                local,
                help,
                fix,
                at,
            } => {
                let headline = match expr {
                    Some(expr) => format!("cannot infer the type of `{expr}` here"),
                    None => "cannot infer the type of this expression here".to_string(),
                };
                let mut d = Diagnostic::coded(code, at, headline);
                if let Some(ref name) = local {
                    d = d.with_label(format!("no use before this one gives `{name}` a type"));
                }
                if let Some((name_span, ty)) = fix {
                    let message = match local {
                        Some(name) => format!("write the type of `{name}`"),
                        None => "write the type".to_string(),
                    };
                    d.with_fix(unsafe_fix(&message, name_span.end_point(), &format!(": {ty}")))
                } else if let Some(help) = help {
                    let example = match help {
                        CannotInferUseHelp::Literal {
                            binding,
                            literal: Literal::None,
                        } => format!("let {binding}: ...? = None"),
                        CannotInferUseHelp::Literal {
                            binding,
                            literal: Literal::EmptyArray,
                        } => format!("let {binding}: [...] = []"),
                        CannotInferUseHelp::Binding {
                            binding,
                            placeholder,
                        } => format!("let {binding}: {placeholder} = ..."),
                        CannotInferUseHelp::Value(Literal::None) => {
                            "let x: ...? = None".to_string()
                        }
                        CannotInferUseHelp::Value(Literal::EmptyArray) => {
                            "let xs: [...] = []".to_string()
                        }
                    };
                    d.with_help(format!("write the type: `{example}`"))
                } else {
                    d
                }
            }
            DiagnosticKind::CannotInferParam {
                param,
                callee,
                example,
                at,
                in_result,
            } => {
                let annotate = if in_result {
                    "annotate the result, or "
                } else {
                    ""
                };
                Diagnostic::coded(code, at, format!("cannot infer `{param}` for `{callee}`"))
                    .with_help(format!("{annotate}write the type: `{example}`"))
            }
            DiagnosticKind::CannotInferSome { callee, at } => {
                Diagnostic::coded(code, at, format!("cannot infer `T` for `{callee}`"))
                    .with_help("annotate the optional's type, as in `let x: i64?? = Some(None)`")
            }
            DiagnosticKind::OneErrorType { second } => {
                Diagnostic::coded(code, second, "a result has one error type")
                    .with_label("second error type")
                    .with_help("declare one enum with a variant for each cause")
            }
            DiagnosticKind::CatchAllSpelling { at, alias_use: _ } => {
                // Stage 5 uses `alias_use` when offering the `AnyError` fix at alias uses.
                Diagnostic::coded(code, at, "`any Error` cannot be an error type")
                    .with_label("an interface value")
                    .with_help(
                        "declare an enum that conforms to `Error`, or use a type parameter `E: Error`",
                    )
            }
            DiagnosticKind::UnusedResult {
                at,
                call,
                bare_method,
                pass_up,
            } => {
                let (message, ignore) = match call {
                    Some(name) if bare_method => (
                        format!("the result of `{name}` may be a failure and is not used"),
                        "`let _ = ...`".to_string(),
                    ),
                    Some(name) => (
                        format!("the result of `{name}` may be a failure and is not used"),
                        format!("`let _ = {name}(...)`"),
                    ),
                    None => (
                        "this result may be a failure and is not used".to_string(),
                        "`let _ = ...`".to_string(),
                    ),
                };
                let help = if pass_up {
                    format!("pass the failure up with `?`, or ignore it on purpose: {ignore}")
                } else {
                    format!("ignore it on purpose: {ignore}")
                };
                Diagnostic::coded(code, at, message)
                    .with_label("may be a failure")
                    .with_help(help)
            }
            DiagnosticKind::CannotFail {
                question,
                at,
                target,
                err_ty,
                returns_optional,
            } => match target {
                CannotFailTarget::UnannotatedClosure => {
                    let message = if question {
                        "`?` passes a failure up, but this closure has no result return type"
                    } else {
                        "`fail` needs a closure with a result return type"
                    };
                    Diagnostic::coded(code, at, message)
                        .with_label("closure has no annotated result return type")
                        .with_help(
                            "annotate the closure's type so it returns a result, such as `let f: (...) -> T | E = ...`",
                        )
                }
                CannotFailTarget::AnnotatedClosure { ret } => {
                    let message = if question {
                        format!("`?` passes a failure up, but this closure returns `{ret}`")
                    } else {
                        format!("`fail` needs a closure that returns a result; this closure returns `{ret}`")
                    };
                    let d = Diagnostic::coded(code, at, message).with_label("closure cannot fail");
                    if question && returns_optional {
                        d.with_help("use `??` or `if let Ok(x) = ...`")
                    } else if let Some(err) = err_ty {
                        d.with_help(format!("change the return type to `{ret} | {err}`"))
                    } else {
                        d
                    }
                }
                CannotFailTarget::Function {
                    name,
                    ret,
                    ret_span,
                } => {
                    let message = if question {
                        format!("`?` passes a failure up, but `{name}` returns `{ret}`")
                    } else {
                        format!("`fail` needs a function that returns a result; `{name}` returns `{ret}`")
                    };
                    let mut d = Diagnostic::coded(code, at, message)
                        .with_label(format!("`{name}` cannot fail"));
                    if let Some(sec) = ret_span {
                        d = d.with_secondary(sec, format!("`{name}` returns `{ret}`"));
                    }
                    if question && returns_optional {
                        d.with_help("use `??` or `if let Ok(x) = ...`")
                    } else if let Some(err) = err_ty {
                        if ret_span.is_some() {
                            d.with_help(format!("change the return type to `{ret} | {err}`"))
                        } else {
                            d.with_help(format!("change the return type to `-> {ret} | {err}`"))
                        }
                    } else {
                        d
                    }
                }
            },
            DiagnosticKind::QuestionOnOptional {
                found,
                at,
                target,
                returns_result,
            } => match target {
                CannotFailTarget::UnannotatedClosure => Diagnostic::coded(
                    code,
                    at,
                    "`?` on an optional needs a closure with an optional return type",
                )
                .with_label(format!("this is `{found}`"))
                .with_help(
                    "annotate the closure's type so it returns an optional, such as `let f: (...) -> T? = ...`",
                ),
                CannotFailTarget::AnnotatedClosure { ret } => {
                    let d = Diagnostic::coded(
                        code,
                        at,
                        format!("`?` on an optional needs a closure that returns an optional; this closure returns `{ret}`"),
                    )
                    .with_label(format!("this is `{found}`"));
                    if returns_result {
                        d.with_help("`x ?? fail ...` turns an empty optional into a failure")
                    } else {
                        d.with_help("use `??` or `if let`")
                    }
                }
                CannotFailTarget::Function {
                    name,
                    ret,
                    ret_span,
                } => {
                    let mut d = Diagnostic::coded(
                        code,
                        at,
                        format!("`?` on an optional needs a function that returns an optional; `{name}` returns `{ret}`"),
                    )
                    .with_label(format!("this is `{found}`"));
                    if let Some(sec) = ret_span {
                        d = d.with_secondary(sec, format!("`{name}` returns `{ret}`"));
                    }
                    if returns_result {
                        d.with_help("`x ?? fail ...` turns an empty optional into a failure")
                    } else {
                        d.with_help("use `??` or `if let`")
                    }
                }
            },
            DiagnosticKind::QuestionOnPlain {
                found,
                at,
                question,
            } => Diagnostic::coded(
                code,
                at,
                format!("`?` works on a result or an optional, found `{found}`"),
            )
            .with_label(format!("this is `{found}`"))
            .with_fix(Fix {
                message: "remove the `?`".to_string(),
                safe: true,
                edits: vec![Edit {
                    span: question,
                    replacement: String::new(),
                }],
            }),
            DiagnosticKind::NoConversion {
                question,
                from,
                to,
                at,
                ret_span,
                ret_info,
                help,
            } => {
                let (message, label) = if question {
                    (
                        format!("`?` cannot turn `{from}` into `{to}`"),
                        format!("fails with `{from}`"),
                    )
                } else {
                    (
                        format!("`fail` cannot turn `{from}` into `{to}`"),
                        format!("this is `{from}`"),
                    )
                };
                let mut d = Diagnostic::coded(code, at, message).with_label(label);
                if let (Some(sec), Some((name, ret))) = (ret_span, ret_info) {
                    d = d.with_secondary(sec, format!("`{name}` returns `{ret}`"));
                }
                match help {
                    Some(NoConversionHelp::Bound { param, to }) => {
                        d.with_help(format!("add the bound `{param}: Convert<{to}>`"))
                    }
                    Some(NoConversionHelp::ToString { expr }) => {
                        d.with_help(format!("`fail {expr}.to_string()`"))
                    }
                    Some(NoConversionHelp::Variant {
                        enum_name,
                        variant,
                        label: Some(label),
                        expr,
                    }) => d.with_help(format!("`fail {enum_name}.{variant}({label}: {expr})`")),
                    Some(NoConversionHelp::Variant {
                        enum_name,
                        variant,
                        label: None,
                        expr,
                    }) => d.with_help(format!("`fail {enum_name}.{variant}({expr})`")),
                    Some(NoConversionHelp::Extend { from, to }) => d.with_help(format!(
                        "`extend {from}: Convert<{to}> {{ fn convert(self) -> {to} {{ ... }} }}`"
                    )),
                    Some(NoConversionHelp::MatchAndFail { to }) => {
                        let article = if (to.len() == 1
                            && matches!(
                                to.as_bytes()[0],
                                b'A' | b'E' | b'F' | b'H' | b'I' | b'L' | b'M' | b'N' | b'O' | b'R' | b'S' | b'X'
                            ))
                            || to.starts_with(['a', 'e', 'i', 'o', 'u', 'A', 'E', 'I', 'O', 'U'])
                        {
                            "an"
                        } else {
                            "a"
                        };
                        d.with_help(format!(
                            "`match` on the result and `fail` with {article} `{to}`"
                        ))
                    }
                    None => d,
                }
            }
            DiagnosticKind::FailMismatch {
                function,
                want,
                got,
                at,
                ret,
                ret_span,
            } => {
                let mut d = Diagnostic::coded(
                    code,
                    at,
                    format!("`{function}` fails with `{want}`, found `{got}`"),
                )
                .with_label(format!("this is `{got}`"));
                if let Some(sec) = ret_span {
                    d = d.with_secondary(sec, format!("`{function}` returns `{ret}`"));
                }
                d
            }
            DiagnosticKind::CannotInferResult { param, variant, at } => Diagnostic::coded(
                code,
                at,
                format!("cannot infer `{param}` for `{variant}`"),
            )
            .with_help("annotate the result's type, as in `let r: i64 | string = Ok(...)`"),
            DiagnosticKind::UnwrapNeedsOptional {
                keyword,
                found,
                at,
                compare,
            } => {
                // A plain `let x = 5` is right, so the message names the pattern.
                let subject = match keyword {
                    Unwrap::Let => "a `let` pattern".to_string(),
                    _ => format!("`{}`", keyword.word()),
                };
                let d = Diagnostic::coded(
                    code,
                    at,
                    format!("{subject} needs an enum or an optional; this is `{found}`"),
                );
                if compare {
                    d.with_help("compare with `==`")
                } else {
                    d
                }
            }
            DiagnosticKind::FunctionNotFound {
                name,
                at,
                suggestion,
            } => {
                let no_suggestion = suggestion.is_none();
                let d = similar(
                    Diagnostic::coded(code, at, format!("cannot find function `{name}`")),
                    at,
                    suggestion,
                );
                match name.as_str() {
                    "assert_eq" => d.with_help(
                        "Sisu uses `assert(a == b)` and prints both values on failure",
                    ),
                    "assert_ne" => d.with_help(
                        "Sisu uses `assert(a != b)` and prints both values on failure",
                    ),
                    "range" if no_suggestion => d.with_help(
                        "Sisu writes ranges with `..` or `..=`, such as `0..n` or `a..=b`",
                    ),
                    _ => d,
                }
            }
            DiagnosticKind::NotAFunction {
                name,
                what,
                at,
                hidden,
            } => {
                let d = Diagnostic::coded(code, at, format!("`{name}` is {what}, not a function"));
                match hidden {
                    Some(HiddenFunction::User(span)) => d
                        .with_secondary(span, "this function is hidden by the local")
                        .with_help("rename the local"),
                    Some(HiddenFunction::Prelude) => d
                        .with_note(format!("a prelude function named `{name}` exists"))
                        .with_help("rename the local"),
                    Some(HiddenFunction::Poisoned) => d.with_help("rename the local"),
                    None => d,
                }
            }
            DiagnosticKind::ArgumentCount {
                name,
                want,
                want_max,
                found,
                at,
                callee,
            } => {
                let message = if let Some(max) = want_max {
                    format!("`{name}` takes {want} or {max} arguments, found {found}")
                } else {
                    let plural = if want == 1 { "" } else { "s" };
                    format!("`{name}` takes {want} argument{plural}, found {found}")
                };
                let d = Diagnostic::coded(code, at, message);
                match callee {
                    Some(CalleeSignature {
                        span,
                        missing,
                        omitted,
                    }) if span.in_prelude() => {
                        if missing.is_empty() {
                            d
                        } else {
                            d.with_note(format!("missing {}", listed_capped(&missing, omitted)))
                        }
                    }
                    Some(CalleeSignature {
                        span,
                        missing,
                        omitted,
                    }) => {
                        let label = if missing.is_empty() {
                            "defined here".to_string()
                        } else {
                            format!(
                                "defined here; missing {}",
                                listed_capped(&missing, omitted)
                            )
                        };
                        d.with_secondary(span, label)
                    }
                    None => d,
                }
            }
            DiagnosticKind::AlreadyConverted {
                value,
                ty,
                at,
                conversion,
                grouped,
                labeled,
                head,
            } => {
                let edit = |span: Span, replacement: &str| Edit {
                    span,
                    replacement: replacement.to_string(),
                };
                // A grouped value keeps the `)` after it, so only `T(` becomes its `(`, and
                // each comment before the value stays: parentheses around the call stay paired.
                // Otherwise the head and the tail go, with those parentheses, in pairs.
                let edits = if grouped {
                    part_edits(&head, "(")
                } else {
                    vec![
                        edit(Span::new(conversion.start(), at.start()), ""),
                        edit(Span::new(at.end(), conversion.end()), ""),
                    ]
                };
                let d = Diagnostic::coded(code, at, format!("{} is already `{ty}`", named(value)));
                if labeled {
                    return d;
                }
                d.with_fix(Fix {
                    message: "remove the conversion".to_string(),
                    safe: true,
                    edits,
                })
            }
            DiagnosticKind::ConvertMismatch {
                to,
                got,
                takes_char,
                takes_string,
                at,
                char_through_i64,
            } => {
                let accepted = match (takes_char, takes_string) {
                    (true, true) => "a number, a `char` or a `string`",
                    (false, true) => "a number or a `string`",
                    (true, false) => "a number or a `char`",
                    (false, false) => "a number",
                };
                let d = Diagnostic::coded(
                    code,
                    at,
                    format!("a conversion to `{to}` takes {accepted}, found `{got}`"),
                );
                match char_through_i64 {
                    Some(expr) => {
                        d.with_help(format!("convert it through `i64`: `{to}(i64({expr}))`"))
                    }
                    None => d,
                }
            }
            DiagnosticKind::LabeledArgument { at, variant: None } => {
                Diagnostic::coded(code, at, "this call takes no labels on its arguments").with_help(
                    "remove the labels: only a constructor, a variant that declares labels, or a conversion between integer types, which takes `wrapping:`, takes labeled arguments",
                )
            }
            DiagnosticKind::ConversionLabel { at, kind } => match kind {
                ConversionLabelKind::WrappingNonInt => Diagnostic::coded(
                    code,
                    at,
                    "only a conversion between integer types takes `wrapping:`",
                ),
                ConversionLabelKind::IntOther { to, label } => {
                    Diagnostic::coded(code, at, format!("`{to}(...)` takes no label `{label}:`"))
                        .with_help("a conversion between integer types takes `wrapping:`")
                }
                ConversionLabelKind::NonIntOther => {
                    Diagnostic::coded(code, at, "this call takes no labels on its arguments")
                        .with_help("a conversion takes no labels")
                }
            },
            DiagnosticKind::LabeledArgument {
                at,
                variant: Some(VariantLabels { path, labels }),
            } => Diagnostic::coded(code, at, format!("`{path}` takes no labels")).with_fix(Fix {
                message: "remove the labels".to_string(),
                safe: false,
                edits: labels
                    .into_iter()
                    .map(|span| Edit {
                        span,
                        replacement: String::new(),
                    })
                    .collect(),
            }),
            DiagnosticKind::MissingField { field, fields, at } => {
                Diagnostic::coded(code, at, format!("missing field `{field}`"))
                    .with_help(field_order(&fields))
            }
            DiagnosticKind::MethodNotField {
                name,
                owner,
                at,
                call,
            } => {
                let d = Diagnostic::coded(
                    code,
                    at,
                    format!("`{name}` is a method of `{owner}`, not a field"),
                );
                match call {
                    Some(safe) => d.with_fix(Fix {
                        message: if safe {
                            format!("call it: `{name}()`")
                        } else {
                            format!("if you meant to call `{name}`, add `()`; it also needs its arguments")
                        },
                        safe,
                        edits: vec![Edit {
                            span: Span::new(at.end(), at.end()),
                            replacement: "()".to_string(),
                        }],
                    }),
                    None => d,
                }
            }
            DiagnosticKind::FieldNotMethod {
                name,
                owner,
                at,
                parens,
                unwrap_receiver,
            } => {
                let d = Diagnostic::coded(
                    code,
                    at,
                    format!("`{name}` is a field of `{owner}`, not a method"),
                );
                if let Some(receiver) = unwrap_receiver {
                    d.with_help(format!(
                        "unwrap it first: `if let f = {receiver}.{name} {{ f() }}`"
                    ))
                } else if let Some(parens) = parens {
                    d.with_fix(Fix {
                        message: "remove the `()`".to_owned(),
                        safe: true,
                        edits: vec![Edit {
                            span: parens,
                            replacement: String::new(),
                        }],
                    })
                } else {
                    d
                }
            }
            DiagnosticKind::PrintArgument { function, join, at } => {
                let d = Diagnostic::coded(code, at, format!("`{function}` takes one value"));
                match join {
                    Some((values, text)) => d.with_fix(Fix {
                        message: "join the values into one string".to_owned(),
                        safe: false,
                        edits: vec![Edit {
                            span: values,
                            replacement: text,
                        }],
                    }),
                    None => d,
                }
            }
            DiagnosticKind::PrintNever { function, at } => Diagnostic::coded(
                code,
                at,
                format!("`{function}` never runs: its argument never finishes"),
            ),
            DiagnosticKind::MayBeNone {
                at,
                peel: Some(Peel {
                    receiver,
                    left,
                    member,
                    layers,
                    help,
                }),
                ..
            } => {
                let d = Diagnostic::coded(
                    code,
                    at,
                    format!(
                        "`{receiver}?.` leaves {} `{left}`, which may be `None`",
                        indefinite(&left),
                    ),
                );
                if help {
                    d.with_help(peel_text("other", &receiver, &member, layers))
                } else {
                    d
                }
            }
            DiagnosticKind::MayBeNone {
                value,
                at,
                access,
                write,
                result_q,
                unwrap,
                ..
            } => {
                let d = Diagnostic::coded(code, at, format!("{} may be `None`", named(value)));
                let d = match unwrap_text(unwrap, access.is_some()) {
                    Some(help) => d.with_help(help),
                    None => d,
                };
                match (access, result_q) {
                    (Some(_), Some(q_span)) => d.with_fix(Fix {
                        message: "if a `None` result is fine, pass the failure up first"
                            .to_string(),
                        safe: true,
                        edits: vec![
                            Edit {
                                span: Span::new(at.start(), at.start()),
                                replacement: "(".to_string(),
                            },
                            Edit {
                                span: Span::new(q_span.end(), q_span.end()),
                                replacement: ")?".to_string(),
                            },
                        ],
                    }),
                    (Some(access), None) => {
                        let fix = if write {
                            "to do nothing when it is `None`, use `?.`"
                        } else {
                            "if a `None` result is fine, use `?.`"
                        };
                        d.with_fix(unsafe_fix(fix, access, "?."))
                    }
                    (None, _) => d,
                }
            }
            DiagnosticKind::NoMember {
                owner,
                kind,
                name,
                at,
                suggestion,
                add,
                static_call,
            } => {
                let no_suggestion = suggestion.is_none();
                let d = similar(
                    Diagnostic::coded(
                        code,
                        at,
                        format!("`{owner}` has no {} `{name}`", kind.word()),
                    ),
                    at,
                    if static_call.is_some() {
                        None
                    } else {
                        suggestion
                    },
                );
                if let Some(call) = static_call {
                    d.with_help(format!("call it on the type: `{call}`"))
                } else if let Some(add) = add {
                    d.with_help(add.help())
                } else if no_suggestion && let Some(help) = foreign_member_help(&owner, kind, &name)
                {
                    d.with_help(help)
                } else {
                    d
                }
            }
            DiagnosticKind::TooManyArguments { class, fields, at } => {
                let plural = if fields == 1 { "" } else { "s" };
                Diagnostic::coded(
                    code,
                    at,
                    format!("too many arguments: `{class}` has {fields} field{plural}"),
                )
            }
            DiagnosticKind::ArgumentNeedsLabel { field, at } => {
                Diagnostic::coded(code, at, "this argument needs a label").with_fix(Fix {
                    message: "label it with its field".to_string(),
                    safe: true,
                    edits: vec![Edit {
                        span: Span::new(at.start(), at.start()),
                        replacement: format!("{field}: "),
                    }],
                })
            }
            DiagnosticKind::FieldOutOfOrder {
                field,
                found,
                fields,
                at,
            } => Diagnostic::coded(
                code,
                at,
                format!("expected field `{field}` here, found `{found}`"),
            )
            .with_help(field_order(&fields)),
            DiagnosticKind::CannotIndex { ty, at, range } => {
                Diagnostic::coded(code, at, format!("cannot index `{ty}`")).with_help(if range {
                    "only arrays and strings take a range index"
                } else {
                    "only arrays can be indexed"
                })
            }
            DiagnosticKind::StringIndex { at, base, usage } => {
                // `string` takes no `[u8]`, so a write has no bytes form. A base with no one-line
                // text has no code to repeat, so the help states the steps.
                let help = match (base, usage) {
                    (Some(base), usage) => {
                        let [bs, cs, i] = string_index_names(&base);
                        match usage {
                            IndexUsage::Read => format!(
                                "for bytes, write `let {bs} = {base}.bytes()` once, then `{bs}[{i}]`; for characters, write `let {cs} = {base}.chars()` once, then `{cs}[{i}]`"
                            ),
                            IndexUsage::Write => format!(
                                "to change a character, write `let mut {cs} = {base}.chars()`, change `{cs}[{i}]`, then write `{base} = string({cs})`"
                            ),
                        }
                    }
                    (None, IndexUsage::Read) => "for bytes, put `bytes()` of the string in a `let`, then index it; for characters, do the same with `chars()`".to_owned(),
                    (None, IndexUsage::Write) => "to change a character, put `chars()` of the string in a `let mut`, change it, then write `string(...)` back".to_owned(),
                };
                Diagnostic::coded(code, at, "a string has no single index")
                    .with_label("this is a string")
                    .with_help(help)
            }
            DiagnosticKind::StringGetNeedsRange { at, base, call } => {
                // A call after a failed `?.` fails again, so its help names the range only.
                let example = match (call, base) {
                    (GetCall::Plain, Some(base)) => format!("{base}.get(1..3)"),
                    (GetCall::Safe, Some(base)) => format!("{base}?.get(1..3)"),
                    (GetCall::SafeFailed | GetCall::Payload, _)
                    | (GetCall::Plain | GetCall::Safe, None) => "1..3".to_owned(),
                };
                Diagnostic::coded(code, at, "a string's `get` takes a range")
                    .with_label("this is not a range")
                    .with_help(format!("write a range, such as `{example}`"))
            }
            DiagnosticKind::ArrayGetTakesIndex { at, base } => {
                // With no `base`, a `?.` or an optional touched the array, and the program has no
                // name to write: `base[a..b]` on an optional array is E0062, and Sisu has no `?[`.
                let range = match base {
                    Some(base) => format!("use `{base}[a..b]`"),
                    None => "index the array with `[a..b]`".to_owned(),
                };
                Diagnostic::coded(code, at, "an array's `get` takes an `i64`, not a range")
                    .with_label("this is a range")
                    .with_help(format!(
                        "{range}, which stops the program when the range is out of bounds"
                    ))
            }
            DiagnosticKind::SumNeedsNumbers {
                method,
                ty,
                at,
                function,
            } => {
                let d = Diagnostic::coded(
                    code,
                    at,
                    format!("`{method}` needs elements of a number type, found `{ty}`"),
                );
                if function {
                    d.with_label(format!("`{method}` is a method, not a function"))
                } else {
                    d
                }
            }
            DiagnosticKind::MethodAsFunction {
                name,
                at,
                receiver,
                bound: Some(bound),
            } => {
                let d = Diagnostic::coded(code, at, format!("`{name}` is a method, not a function"));
                // The label always has a `need`, so `Holds`, which reads the type, does not occur.
                let d = d.with_label(bound.label.text("", &bound.interface));
                let call = match receiver {
                    MethodReceiver::SelfValue { .. } => {
                        format!("call `{name}` as a method of `self`")
                    }
                    MethodReceiver::Optional { .. } => format!("call `{name}` with `?.`"),
                    MethodReceiver::Argument { .. } => format!("call `{name}` as a method"),
                };
                let fix = if bound.takes { "" } else { " and fix its arguments" };
                match conform_help(bound.add.as_ref(), bound.make.as_ref()) {
                    Some(help) => d.with_help(format!("{help}, then {call}{fix}")),
                    None => d,
                }
            }
            DiagnosticKind::MethodAsFunction {
                name,
                at,
                receiver,
                bound: None,
            } => {
                let d = Diagnostic::coded(code, at, format!("`{name}` is a method, not a function"));
                let (message, safe, edits) = match receiver {
                    // The first argument was checked without its parameter's type, so a correct
                    // call can be unsafe: the message does not say that the arguments are wrong.
                    MethodReceiver::SelfValue { safe } => (
                        if safe {
                            format!("call `{name}` as a method of `self`")
                        } else {
                            format!("try calling `{name}` as a method of `self`")
                        },
                        safe,
                        vec![Edit {
                            span: Span::new(at.start(), at.start()),
                            replacement: "self.".to_string(),
                        }],
                    ),
                    MethodReceiver::Argument { argument, safe } => (
                        method_form_message(&name, safe),
                        safe,
                        argument.edits(&format!(".{name}(")),
                    ),
                    MethodReceiver::Optional {
                        argument,
                        value,
                        takes,
                    } => {
                        let value = named(value);
                        let d = d.with_help(format!(
                            "{value} may be `None`: to call `{name}` only when it is present, unwrap it with `if let`"
                        ));
                        let fix = if takes { "" } else { ", then fix its arguments" };
                        return d.with_fix(Fix {
                            message: format!(
                                "to skip the call when {value} is `None`, call `{name}` with `?.`{fix}"
                            ),
                            safe: false,
                            edits: argument.edits(&format!("?.{name}(")),
                        });
                    }
                };
                d.with_fix(Fix {
                    message,
                    safe,
                    edits,
                })
            }
            DiagnosticKind::NestingTooDeep {
                at,
                limit,
                form: NestingForm::Tree,
            } => Diagnostic::coded(code, at, "nesting is too deep")
                .with_help(format!("the limit is {limit} levels")),
            DiagnosticKind::NestingTooDeep {
                at,
                limit,
                form: NestingForm::Chain,
            } => Diagnostic::coded(code, at, format!("this chain makes the nesting deeper than {limit} levels"))
                .with_label("each operator, call, field or index in a chain adds one level")
                .with_help("put a part of the chain in a `let`"),
            DiagnosticKind::NestingTooDeep {
                at,
                limit,
                form: NestingForm::ElseIf,
            } => Diagnostic::coded(
                code,
                at,
                format!("this `else if` chain makes the nesting deeper than {limit} levels"),
            )
            .with_label("each `else if` adds one level")
            .with_help("write the branches as `match` arms with `if` guards"),
            DiagnosticKind::NestingTooDeep {
                at,
                limit,
                form: NestingForm::Alias(ty),
            } => Diagnostic::coded(
                code,
                at,
                format!("the type that `{ty}` names nests deeper than {limit} levels"),
            )
            .with_help("hold an inner part in a field of an enum or a struct"),
            DiagnosticKind::InvalidUtf8 { at } => {
                Diagnostic::coded(code, at, "source is not valid UTF-8")
                    .with_help("save the file as UTF-8")
            }
            DiagnosticKind::AssignToSelf { at, take } => {
                let d = Diagnostic::coded(code, at, "cannot assign to `self`");
                match take {
                    Some(take) => take_self(d, take),
                    None => d,
                }
            }
            DiagnosticKind::AssignToFunction { name, at } => {
                Diagnostic::coded(code, at, format!("`{name}` is a function, not a variable"))
            }
            DiagnosticKind::MutOnUnderscore { at, remove } => {
                Diagnostic::coded(code, at, "`_` binds nothing, so it cannot be `mut`").with_fix(
                    Fix {
                        message: "use `let _`".to_string(),
                        safe: true,
                        edits: vec![Edit {
                            span: remove,
                            replacement: String::new(),
                        }],
                    },
                )
            }
            DiagnosticKind::UnderscoreValue { at, bind } => {
                let d = Diagnostic::coded(code, at, "`_` is not a value");
                if bind {
                    d.with_fix(Fix {
                        message: "bind it with `let _`".to_string(),
                        safe: true,
                        edits: vec![Edit {
                            span: Span::new(at.start(), at.start()),
                            replacement: "let ".to_string(),
                        }],
                    })
                } else {
                    d
                }
            }
            DiagnosticKind::UnderscoreName { at } => {
                Diagnostic::coded(code, at, "`_` cannot be a name")
            }
            DiagnosticKind::BlockAsStatement { at } => {
                Diagnostic::coded(code, at, "a block cannot stand alone as a statement")
                    .with_help("bind its value: `let x = { ... }`")
            }
            DiagnosticKind::JumpInLoopHeader { keyword, at, loop_at } => {
                Diagnostic::coded(code, at, format!("`{keyword}` cannot appear in a loop header"))
                    .with_secondary(loop_at, "the header of this loop")
            }
            DiagnosticKind::ReservedWord { word, at } => {
                if word == "class" {
                    Diagnostic::coded(code, at, "Sisu has no classes: use `struct`")
                } else {
                    Diagnostic::coded(
                        code,
                        at,
                        format!("`{word}` is reserved for a later version of Sisu"),
                    )
                }
            }
            DiagnosticKind::ConstInFunction { at } => {
                Diagnostic::coded(code, at, "`const` is declared at the top level").with_fix(Fix {
                    message: "use `let`".to_string(),
                    safe: true,
                    edits: vec![Edit {
                        span: at,
                        replacement: "let".to_string(),
                    }],
                })
            }
            DiagnosticKind::ConstantType { at } => Diagnostic::coded(
                code,
                at,
                "a constant is a number type, `bool`, `char` or `string`",
            ),
            DiagnosticKind::ConstantNotKnown { at, interpolation } => if interpolation {
                Diagnostic::coded(code, at, "a constant's value cannot use interpolation")
                    .with_help("join `string` constants with `+`, or use a `let` in a function")
            } else {
                Diagnostic::coded(code, at, "a constant's value must be known at compile time")
                    .with_help("use literals, operators and earlier constants")
            },
            DiagnosticKind::ConstantOrder {
                name,
                user,
                at,
                declared,
                itself,
            } => if itself {
                Diagnostic::coded(code, at, format!("`{name}` cannot use itself"))
            } else {
                Diagnostic::coded(code, at, format!("`{name}` is declared below `{user}`"))
                    .with_help(format!("move `{name}` above `{user}`"))
            }
            .with_secondary(declared, "declared here"),
            DiagnosticKind::ConstantPanics { panic, at } => {
                Diagnostic::coded(code, at, panic.message())
            }
            DiagnosticKind::UnknownEscape { found, at, literal } => {
                let escape = if invisible(found) {
                    format!("`\\` followed by {}", shown(found))
                } else {
                    format!("`\\{found}`")
                };
                let help = match literal {
                    LiteralKind::Byte | LiteralKind::ByteStr => {
                        r#"the byte escapes are `\n`, `\t`, `\r`, `\0`, `\\`, `\"`, `\'` and `\xHH`"#
                    }
                    LiteralKind::Char
                    | LiteralKind::String
                    | LiteralKind::RawString
                    | LiteralKind::MultilineString
                    | LiteralKind::RawMultilineString
                    | LiteralKind::RawByteStr => {
                        r#"the escapes are `\n`, `\t`, `\r`, `\0`, `\\`, `\"`, `\'`, `\{`, `\}` and `\u{...}`"#
                    }
                };
                let diagnostic =
                    Diagnostic::coded(code, at, format!("unknown escape {escape}")).with_help(help);
                // In a `char` or byte literal a second backslash would make two units.
                match literal {
                    LiteralKind::String
                    | LiteralKind::MultilineString
                    | LiteralKind::ByteStr => diagnostic.with_fix(unsafe_fix(
                        r"if you meant a backslash, write `\\`",
                        Span::new(at.start(), at.start()),
                        "\\",
                    )),
                    LiteralKind::Char
                    | LiteralKind::RawString
                    | LiteralKind::RawMultilineString
                    | LiteralKind::Byte
                    | LiteralKind::RawByteStr => diagnostic,
                }
            }
            DiagnosticKind::MalformedByteEscape { at } => {
                Diagnostic::coded(code, at, r"malformed `\x` escape")
                    .with_help(r"write `\x` and two ASCII hex digits")
            }
            DiagnosticKind::NonAsciiInByteLiteral { at, raw } => {
                let help = if raw {
                    r#"use a non-raw byte string (`b"..."`) with `\xHH` for a byte above 0x7F"#
                } else {
                    r"write `\xHH` with two hex digits for a byte above 0x7F"
                };
                Diagnostic::coded(code, at, "byte literals only accept ASCII characters")
                    .with_help(help)
            }
            DiagnosticKind::MalformedUnicodeEscape { at } => {
                Diagnostic::coded(code, at, r"malformed `\u` escape")
                    .with_help(r"write `\u{` and 1 to 6 hex digits, then `}`")
            }
            DiagnosticKind::NotScalarValue { escape, at } => {
                Diagnostic::coded(code, at, format!("`{escape}` is not a Unicode scalar value"))
                    .with_help("scalar values run from 0 to 10FFFF, without D800 to DFFF")
            }
            DiagnosticKind::NotOneCodePoint { at, string, byte } => {
                let message = if byte {
                    "a byte literal holds one ASCII byte"
                } else {
                    "a `char` holds one code point"
                };
                let d = Diagnostic::coded(code, at, message);
                if string {
                    let quote = |at| Edit {
                        span: Span::new(at, at + 1),
                        replacement: "\"".to_string(),
                    };
                    let open = if byte { at.start() + 1 } else { at.start() };
                    let fix_message = if byte {
                        "if you meant a byte string, write it in double quotes"
                    } else {
                        "if you meant a string, write it in double quotes"
                    };
                    d.with_fix(Fix {
                        message: fix_message.to_string(),
                        safe: false,
                        edits: vec![quote(open), quote(at.end() - 1)],
                    })
                } else {
                    d
                }
            }
            DiagnosticKind::LiteralNotClosed {
                kind,
                at,
                interpolation,
                end_of_file,
            } => match kind {
                LiteralKind::Char => Diagnostic::coded(code, at, "`char` literal is not closed"),
                LiteralKind::String => {
                    let d = Diagnostic::coded(code, at, "string literal is not closed");
                    if interpolation {
                        d.with_help(r"a `{` starts an interpolation: end it with `}`, or write `\{` for a literal brace")
                    } else if end_of_file {
                        d
                    } else {
                        d.with_help(r"write `\n` for a line break")
                    }
                }
                LiteralKind::RawString => {
                    Diagnostic::coded(code, at, "raw string literal is not closed")
                }
                LiteralKind::MultilineString => {
                    let d = Diagnostic::coded(code, at, "multiline string literal is not closed");
                    if interpolation {
                        d.with_help(r"a `{` starts an interpolation: end it with `}`, or write `\{` for a literal brace")
                    } else {
                        d
                    }
                }
                LiteralKind::RawMultilineString => {
                    Diagnostic::coded(code, at, "raw multiline string literal is not closed")
                }
                LiteralKind::Byte => Diagnostic::coded(code, at, "byte literal is not closed"),
                LiteralKind::ByteStr => {
                    let d = Diagnostic::coded(code, at, "byte string literal is not closed");
                    if end_of_file {
                        d
                    } else {
                        d.with_help(r"write `\n` for a line break")
                    }
                }
                LiteralKind::RawByteStr => {
                    Diagnostic::coded(code, at, "raw byte string literal is not closed")
                }
            },
            DiagnosticKind::MultilineStringDelimiter { form, at } => match form {
                MultilineDelimiterForm::Opening => Diagnostic::coded(
                    code,
                    at,
                    "multiline string opening delimiter must be followed by a line break",
                )
                .with_label("unexpected text on the opening line")
                .with_help("move this text onto the next line"),
                MultilineDelimiterForm::Closing => Diagnostic::coded(
                    code,
                    at,
                    "multiline string closing delimiter must start on its own line",
                )
                .with_label("text appears before this closing delimiter")
                .with_help("move the closing `\"\"\"` onto a new line"),
                MultilineDelimiterForm::Interpolation => Diagnostic::coded(
                    code,
                    at,
                    "a multiline string cannot appear inside an interpolation",
                )
                .with_label("multiline string inside an interpolation")
                .with_help("bind the multiline string with `let` first"),
                MultilineDelimiterForm::ByteString => Diagnostic::coded(
                    code,
                    at,
                    "multiline byte strings are not supported",
                )
                .with_label("multiline byte string delimiter")
                .with_help("use a single-line byte string literal (`b\"...\"` or `br\"...\"`)"),
            },
            DiagnosticKind::MultilineStringIndent { at, closing } => Diagnostic::coded(
                code,
                at,
                "multiline string line does not match closing indentation",
            )
            .with_label("does not match closing delimiter indentation")
            .with_secondary(closing, "closing delimiter indentation is here")
            .with_help("match the spaces and tabs before the closing `\"\"\"`"),
            DiagnosticKind::ArithmeticOnChar { at } => {
                Diagnostic::coded(code, at, "arithmetic does not apply to `char`").with_help(
                    "convert through `i64`, then give a default: `char(i64(c) + 1) ?? c`",
                )
            }
            DiagnosticKind::BraceInString { at } => {
                Diagnostic::coded(code, at, "a `}` in a string must be escaped").with_fix(Fix {
                    message: r"write `\}`".to_string(),
                    safe: true,
                    edits: vec![backslash(at.start())],
                })
            }
            DiagnosticKind::EmptyInterpolation { at } => {
                Diagnostic::coded(code, at, "empty interpolation").with_fix(Fix {
                    message: r"write `\{\}` for literal braces".to_string(),
                    safe: false,
                    edits: vec![backslash(at.start()), backslash(at.end() - 1)],
                })
            }
            DiagnosticKind::CommentInInterpolation { at } => {
                Diagnostic::coded(code, at, "a comment cannot appear inside an interpolation")
            }
            DiagnosticKind::PrintsOptional {
                value,
                at,
                result: true,
                pass_up,
            } => {
                let (subject, help) = match (value, pass_up) {
                    (Some(path), true) => (format!("`{path}`"), format!("`{path}?`")),
                    (None, true) => ("this value".to_string(), "`?`".to_string()),
                    (Some(path), false) => {
                        (format!("`{path}`"), format!("`{path} ?? ...` or `match`"))
                    }
                    (None, false) => ("this value".to_string(), "`?? ...` or `match`".to_string()),
                };
                Diagnostic::coded(
                    code,
                    at,
                    format!("{subject} is a result, so this writes `Ok(...)` or `Err(...)`"),
                )
                .with_help(help)
            }
            DiagnosticKind::PrintsOptional {
                value,
                at,
                result: false,
                ..
            } => {
                let (subject, call) = match value {
                    Some(path) => (format!("`{path}`"), format!("`{path}.to_string()`")),
                    None => ("this value".to_string(), "`.to_string()` on the value".to_string()),
                };
                Diagnostic::coded(
                    code,
                    at,
                    format!("{subject} can be `None`, and then this writes the word \"None\""),
                )
                .with_help(format!(
                    "use `if let`, give a default with `??`, or call {call} to write \"None\" on purpose"
                ))
            }
            DiagnosticKind::WriteToCopy {
                place,
                root,
                at,
                copy,
                help,
            } => {
                let (of, name) = match place {
                    Some(place) => (format!("`{place}`"), place),
                    None => (format!("a part of `{root}`"), root),
                };
                Diagnostic::coded(
                    code,
                    at,
                    format!("this writes to a copy of {of}, and nothing reads the copy"),
                )
                .with_label(format!("`{name}` does not change"))
                .with_secondary(copy, "a copy")
                .with_help(help)
            }
            DiagnosticKind::TodoLeft { at } => {
                Diagnostic::coded(code, at, "`todo` panics when it runs")
            }
            DiagnosticKind::TodoForm { at, delete, safe } => Diagnostic::coded(
                code,
                at,
                "`todo` takes one message in parentheses, or none",
            )
            .with_fix(Fix {
                message: "remove it".to_string(),
                safe,
                edits: vec![Edit {
                    span: delete,
                    replacement: String::new(),
                }],
            }),
            DiagnosticKind::ConversionInConstant { to, at, fix } => {
                let article = if to.starts_with('i') { "an" } else { "a" };
                let d =
                    Diagnostic::coded(code, at, "a constant cannot use a conversion that can fail")
                        .with_label(format!("`{to}(...)` gives {article} `{to}?`"));
                match fix {
                    Some(TypedLiteral {
                        call,
                        literal,
                        annotate,
                    }) => {
                        let mut edits: Vec<Edit> = annotate
                            .into_iter()
                            .map(|(at, ty)| Edit {
                                span: Span::new(at, at),
                                replacement: format!(": {ty}"),
                            })
                            .collect();
                        edits.push(Edit {
                            span: call,
                            replacement: literal,
                        });
                        d.with_fix(Fix {
                            message: "write the literal with its type".to_string(),
                            safe: true,
                            edits,
                        })
                    }
                    None => d,
                }
            }
            DiagnosticKind::UnusedValue {
                ty,
                at,
                arm,
                sites,
                lazy,
            } => {
                let d = Diagnostic::coded(code, at, format!("unused value of type `{ty}`"));
                if let Some((method, unit_item)) = lazy {
                    let d = d
                        .with_note(format!(
                            "`{method}` is lazy: nothing runs until a `for` or an eager method runs the iterator"
                        ))
                        .with_help(
                            "loop over it with `for`, or run it with an eager method such as `count` or `to_array`",
                        );
                    return if unit_item {
                        d.with_note("to run code for each element, use `for`")
                    } else {
                        d
                    };
                }
                let help = if arm {
                    "use it, or write `{ let _ = ... }` to drop it on purpose"
                } else {
                    "use it, or write `let _ =` to drop it on purpose"
                };
                let mut edits = Vec::new();
                for (site, arm) in sites {
                    let start = Span::new(site.start(), site.start());
                    if arm {
                        edits.push(Edit {
                            span: start,
                            replacement: "{ let _ = ".to_string(),
                        });
                        edits.push(Edit {
                            span: Span::new(site.end(), site.end()),
                            replacement: " }".to_string(),
                        });
                    } else {
                        edits.push(Edit {
                            span: start,
                            replacement: "let _ = ".to_string(),
                        });
                    }
                }
                let d = d.with_help(help);
                if edits.is_empty() {
                    return d;
                }
                d.with_fix(Fix {
                    message: "drop it on purpose".to_string(),
                    safe: false,
                    edits,
                })
            }
            DiagnosticKind::TypeAsValue { name, at, alias: None } => {
                Diagnostic::coded(code, at, format!("`{name}` is a type, not a value"))
            }
            DiagnosticKind::TypeAsValue { name, at, alias: Some(ty) } => Diagnostic::coded(
                code,
                at,
                format!("`{name}` is a type alias of `{ty}`, which has no constructor"),
            ),
            DiagnosticKind::InterfaceAsValue { name, at } => {
                Diagnostic::coded(code, at, format!("`{name}` is an interface, not a value"))
            }
            DiagnosticKind::ParamAsValue { name, what, at } => {
                Diagnostic::coded(code, at, format!("`{name}` is {what}, not a value"))
            }
            DiagnosticKind::EnumAsValue { name, variant, at } => {
                let d = Diagnostic::coded(code, at, format!("`{name}` is an enum, not a value"));
                match variant {
                    Some(variant) => d.with_help(format!("write a variant, such as `{variant}`")),
                    None => d,
                }
            }
            DiagnosticKind::FunctionAsValue {
                name,
                at,
                takes_arguments,
            } => {
                let d = Diagnostic::coded(code, at, format!("`{name}` is a function, not a value"));
                d.with_help(if takes_arguments {
                    "call it with its arguments".to_string()
                } else {
                    format!("call it: `{name}()`")
                })
            }
            DiagnosticKind::MathIdiom { written, fix } => {
                let d = Diagnostic::coded(
                    code,
                    written,
                    "math in Sisu is methods and constants on the number types",
                );
                let Some(fix) = fix else { return d };
                match fix {
                    MathFix::Constant { name } => {
                        let form = format!("f64.{name}");
                        d.with_fix(Fix {
                            message: format!("write `{form}`"),
                            safe: true,
                            edits: vec![Edit {
                                span: written,
                                replacement: form,
                            }],
                        })
                    }
                    MathFix::Method { form } => d.with_help(format!("write `{form}`")),
                }
            }
            DiagnosticKind::PowerOperator { at, fix } => {
                let d = Diagnostic::coded(code, at, "Sisu has no `**`").with_help("use `x.pow(y)`");
                match fix {
                    Some(PowerFix { left, right }) => d.with_fix(Fix {
                        message: "try a `pow` call, which needs a float on the left".to_string(),
                        safe: false,
                        edits: vec![
                            Edit {
                                span: Span::new(left.end(), right.start()),
                                replacement: ".pow(".to_string(),
                            },
                            Edit {
                                span: Span::new(right.end(), right.end()),
                                replacement: ")".to_string(),
                            },
                        ],
                    }),
                    None => d,
                }
            }
            DiagnosticKind::MalformedFormatSpec { at } => {
                Diagnostic::coded(code, at, "a format spec is `#` or `[<^>][width][.precision]`")
            }
            DiagnosticKind::UnsupportedFormatSpec { at, form: SpecForm::Plain } => {
                Diagnostic::coded(
                    code,
                    at,
                    "Sisu's format specs take `#`, or an alignment, a width and a precision",
                )
            }
            DiagnosticKind::UnsupportedFormatSpec { at, form: SpecForm::Pretty(limit) } => {
                Diagnostic::coded(
                    code,
                    at,
                    "`#` does not combine with a width, alignment or precision",
                )
                .with_help(match limit {
                    None => "remove the `#`, or the width, alignment and precision",
                    Some(SpecLimit::Width) => {
                        "remove the width, alignment and precision, or remove the `#` and limit the width to 1000"
                    }
                    Some(SpecLimit::Precision) => {
                        "remove the width, alignment and precision, or remove the `#` and limit the precision to 30"
                    }
                    Some(SpecLimit::Both) => {
                        "remove the width, alignment and precision, or remove the `#` and limit the width to 1000 and precision to 30"
                    }
                })
            }
            DiagnosticKind::UnsupportedFormatSpec { at, form: SpecForm::Debug } => {
                Diagnostic::coded(code, at, "Sisu's format specs have no `?`")
                    .with_help("Sisu shows a value with its `Display`")
                    .with_fix(safe_fix("delete the `:?`", at, ""))
            }
            DiagnosticKind::UnsupportedFormatSpec { at, form: SpecForm::DebugSpec } => {
                Diagnostic::coded(code, at, "Sisu's format specs have no `?`")
                    .with_help("Sisu shows a value with its `Display`")
                    .with_fix(safe_fix("delete the `?`", last_byte(at), ""))
            }
            DiagnosticKind::UnsupportedFormatSpec { at, form: SpecForm::PrettyDebug } => {
                Diagnostic::coded(code, at, "Sisu's format specs have no `#?`").with_fix(
                    safe_fix(
                        "delete the `?`: `#` alone lays the value out over lines",
                        last_byte(at),
                        "",
                    ),
                )
            }
            DiagnosticKind::FormatSpecLimit { at, width } => Diagnostic::coded(
                code,
                at,
                if width {
                    "a width is at most 1000"
                } else {
                    "a precision is at most 30"
                },
            ),
            DiagnosticKind::PrecisionNeedsF64 { ty, at, help } => {
                let d = Diagnostic::coded(code, at, "needs a float")
                    .with_label(format!("the value is `{ty}`"));
                match help {
                    Some(PrecisionHelp::Default { part, spec }) => d.with_help(format!(
                        "give a default with `??` first, for example `{{{part} ?? 0.0{spec}}}`"
                    )),
                    Some(PrecisionHelp::Convert(part)) => {
                        d.with_help(format!("convert it with `f64({part})`"))
                    }
                    None => d,
                }
            }
            DiagnosticKind::VariantAfterMethod { at, first_method } => {
                Diagnostic::coded(code, at, "variants come before methods")
                    .with_secondary(first_method, "the first method")
            }
            DiagnosticKind::VariantCase { fix, at } => {
                let message = "a variant name starts with an upper-case letter";
                match fix {
                    VariantFix::None => Diagnostic::coded(code, at, message),
                    VariantFix::Name(capitalized) => {
                        Diagnostic::coded(code, at, format!("{message}: `{capitalized}`"))
                            .with_fix(unsafe_fix("capitalize it", at, &capitalized))
                    }
                    VariantFix::Taken { name, kind } => Diagnostic::coded(code, at, message)
                        .with_help(format!("`{name}` {}; use a different name", kind.phrase())),
                }
            }
            DiagnosticKind::MixedLabels { variant, at } => Diagnostic::coded(
                code,
                at,
                format!("label every field of `{variant}` or none"),
            ),
            DiagnosticKind::EmptyEnum { name, at } => {
                Diagnostic::coded(code, at, format!("`{name}` needs at least one variant"))
            }
            DiagnosticKind::EnumNamedLocal { name, at, optional } => Diagnostic::coded(
                code,
                at,
                format!(
                    "`{name}` names {}",
                    if optional { "an optional type" } else { "an enum" }
                ),
            ),
            DiagnosticKind::BareVariant {
                name,
                enums,
                labelled,
                in_constant,
                at,
            } => {
                // The whole span is replaced, so parentheses around the name go. The fix is certain
                // only when one enum has the variant and not inside a constant initializer.
                let safe = enums.len() == 1 && !in_constant;
                let qualify = |e: &String| Fix {
                    message: format!("write `{e}.{name}`"),
                    safe,
                    edits: vec![Edit {
                        span: at,
                        replacement: format!("{e}.{name}"),
                    }],
                };
                let d = match enums.as_slice() {
                    [e] => Diagnostic::coded(
                        code,
                        at,
                        format!("`{name}` is a variant of `{e}`; write `{e}.{name}`"),
                    ),
                    several => {
                        let paths: Vec<_> =
                            several.iter().map(|e| format!("`{e}.{name}`")).collect();
                        Diagnostic::coded(
                            code,
                            at,
                            format!("`{name}` is a variant of several enums"),
                        )
                        .with_help(format!("write one of {}", paths.join(", ")))
                    }
                };
                // A fix that writes a loop label's name after `break` does not parse.
                enums
                    .iter()
                    .filter(|e| !labelled.contains(e))
                    .fold(d, |d, e| d.with_fix(qualify(e)))
            }
            DiagnosticKind::UnknownVariant {
                enum_name,
                name,
                at,
                suggestion,
            } => similar(
                Diagnostic::coded(code, at, format!("`{enum_name}` has no variant `{name}`")),
                at,
                suggestion,
            ),
            DiagnosticKind::VariantForm {
                path,
                payload,
                held,
                at,
            } => {
                if payload {
                    Diagnostic::coded(
                        code,
                        at,
                        format!("`{path}` needs its payload: `{path}(...)`"),
                    )
                } else {
                    Diagnostic::coded(code, at, format!("`{path}` holds nothing; write `{path}`"))
                        .with_fix(Fix {
                            message: "remove the parentheses".to_string(),
                            // Arguments or a comment would be deleted with the parentheses.
                            safe: !held,
                            edits: vec![Edit {
                                span: at,
                                replacement: String::new(),
                            }],
                        })
                }
            }
            DiagnosticKind::MemberKind {
                name,
                type_name,
                method,
                at,
                receiver,
            } => {
                let message = if method {
                    format!("`{name}` is a method of `{type_name}`; call it on a value")
                } else {
                    format!("`{name}` is a variant; build it with `{type_name}.{name}`")
                };
                let d = Diagnostic::coded(code, at, message);
                match receiver {
                    Some(TypeReceiver {
                        argument,
                        takes,
                        safe,
                    }) => d.with_fix(Fix {
                        message: method_form_message(&name, takes),
                        safe,
                        edits: argument.edits(&format!(".{name}(")),
                    }),
                    None => d,
                }
            }
            DiagnosticKind::EnumField { enum_name, at } => Diagnostic::coded(
                code,
                at,
                format!("`{enum_name}` has no fields; take it apart with `match`"),
            ),
            DiagnosticKind::MatchIdiom { form, at } => match form {
                MatchIdiomForm::Switch => Diagnostic::coded(code, at, "Sisu writes `match`")
                    .with_fix(unsafe_fix("write `match`", at, "match")),
                MatchIdiomForm::Case { remove } => {
                    let d = Diagnostic::coded(code, at, "an arm is `pattern => body`, with no `case`");
                    match remove {
                        Some(remove) => d.with_fix(Fix {
                            message: "remove the `case`".to_string(),
                            safe: false,
                            edits: remove
                                .into_iter()
                                .map(|span| Edit {
                                    span,
                                    replacement: String::new(),
                                })
                                .collect(),
                        }),
                        None => d,
                    }
                }
                MatchIdiomForm::Default => {
                    Diagnostic::coded(code, at, "Sisu uses `_ =>`, not `default:`")
                        .with_fix(safe_fix("write `_ =>`", at, "_ =>"))
                }
                MatchIdiomForm::Else => {
                    Diagnostic::coded(code, at, "Sisu uses `_` for a catch-all arm, not `else`")
                        .with_fix(safe_fix("write `_`", at, "_"))
                }
                MatchIdiomForm::Arrow => Diagnostic::coded(code, at, "an arm uses `=>`")
                    .with_fix(safe_fix("write `=>`", at, "=>")),
                MatchIdiomForm::EnumClass { remove } => Diagnostic::coded(
                    code,
                    at,
                    "Sisu declares an enum with `enum`, not `enum class`",
                )
                .with_fix(safe_fix("remove the `class`", remove, "")),
                MatchIdiomForm::Path { name, member } => Diagnostic::coded(
                    code,
                    at,
                    format!("Sisu writes `{name}.{member}`, not `{name}::{member}`"),
                )
                .with_fix(safe_fix("write `.`", at, ".")),
            },
            DiagnosticKind::PatternForm { form, at } => match form {
                ForeignPattern::Labels { form, labels } => {
                    let d = Diagnostic::coded(
                        code,
                        at,
                        format!("a pattern binds by position: `{form}`"),
                    );
                    match labels {
                        Some(labels) => d.with_fix(Fix {
                            message: "remove the labels".to_string(),
                            // Labels out of order would swap the bindings.
                            safe: false,
                            edits: labels
                                .into_iter()
                                .map(|span| Edit {
                                    span,
                                    replacement: String::new(),
                                })
                                .collect(),
                        }),
                        None => d,
                    }
                }
                ForeignPattern::Braces { form, fix } => {
                    let found = Diagnostic::coded(
                        code,
                        at,
                        "patterns use `(` and `)`, not `{` and `}`",
                    );
                    match fix {
                        Some((replace, fields)) => {
                            found.with_fix(unsafe_fix(&format!("write `{form}`"), replace, &fields))
                        }
                        None => found.with_help(format!("write `{form}`")),
                    }
                }
                ForeignPattern::TypeArgs { fix } => {
                    let d = Diagnostic::coded(code, at, "a pattern takes no type arguments")
                        .with_help("the type of the matched value gives the type arguments");
                    if fix {
                        d.with_fix(safe_fix("remove the type arguments", at, ""))
                    } else {
                        d
                    }
                }
                ForeignPattern::LeadingDot { remove, safe } => {
                    let fix = Fix {
                        message: "remove `.`".to_string(),
                        safe,
                        edits: vec![Edit {
                            span: remove,
                            replacement: String::new(),
                        }],
                    };
                    Diagnostic::coded(code, remove, "a pattern does not start with `.`")
                        .with_help("write the variant name without `.`")
                        .with_fix(fix)
                }
            },
            DiagnosticKind::CannotMatch { ty, at } => {
                Diagnostic::coded(code, at, format!("cannot `match` on `{ty}`"))
                    .with_help("`match` takes enums, optionals, integers, `bool`, `char` and `string`")
            }
            DiagnosticKind::NotVariantHere { name, lower, at } => {
                let d = Diagnostic::coded(code, at, format!("`{name}` is not a variant here"));
                let help = "a binding starts with a lower-case letter";
                match lower {
                    LowerName::Binding(lower) => d
                        .with_help(help)
                        .with_fix(unsafe_fix(&format!("write `{lower}`"), at, &lower)),
                    LowerName::Keyword(lower) => d.with_help(format!(
                        "{help}, but `{lower}` is a keyword; use a different name"
                    )),
                    LowerName::Reserved(lower) => d.with_help(format!(
                        "{help}, but `{lower}` is reserved; use a different name"
                    )),
                }
            }
            DiagnosticKind::ConstantInPattern { name, at, guard } => {
                let d = Diagnostic::coded(
                    code,
                    at,
                    format!("`{name}` is a constant; a pattern cannot compare with it"),
                );
                match guard {
                    Some(GuardHelp::Rewritten(guard)) => {
                        d.with_help(format!("use a guard: `{guard}`"))
                    }
                    Some(GuardHelp::InWords) => d.with_help(format!(
                        "use a guard: bind a name and compare it with `{name}`"
                    )),
                    None => d,
                }
            }
            DiagnosticKind::OnlyNamePosition { ty, at } => Diagnostic::coded(
                code,
                at,
                format!("a `{ty}` position takes only a name or `_`"),
            ),
            DiagnosticKind::SubpatternCount {
                variant,
                fields,
                found,
                at,
            } => {
                let plural = if fields == 1 { "" } else { "s" };
                Diagnostic::coded(
                    code,
                    at,
                    format!("`{variant}` has {fields} field{plural}, the pattern has {found}"),
                )
            }
            DiagnosticKind::BoundTwice {
                name,
                at,
                first,
                guard,
            } => {
                let d =
                    Diagnostic::coded(code, at, format!("`{name}` is bound twice in this pattern"))
                        .with_secondary(first, "first bound here");
                match guard {
                    Some(GuardHelp::Rewritten(guard)) => {
                        d.with_help(format!("use a guard: `{guard}`"))
                    }
                    Some(GuardHelp::InWords) => d.with_help(format!(
                        "use a guard: bind a second name and compare it with `{name}`"
                    )),
                    None => d,
                }
            }
            DiagnosticKind::PatternMismatch { want, found, at } => Diagnostic::coded(
                code,
                at,
                format!("expected a pattern for `{want}`, found `{found}`"),
            ),
            DiagnosticKind::NonExhaustive {
                missing,
                more,
                partly,
                guarded,
                gap,
                at,
                insert,
                indent,
                close,
            } => {
                let names = listed_capped(&missing, more);
                let d = Diagnostic::coded(code, at, format!("`match` does not cover {names}"));
                let d = if guarded {
                    d.with_label("a guarded arm may not match")
                } else {
                    d
                };
                let d = if gap { d.with_help("add `_ =>`") } else { d };
                let d = match partly {
                    Some((arm, pattern, payload)) => {
                        d.with_secondary(arm, format!("`{pattern}` covers only `{payload}`"))
                    }
                    None => d,
                };
                let Some(insert) = insert else { return d };
                let (patterns, message): (Vec<&str>, String) =
                    if gap || missing.as_slice() == ["_"] {
                        (vec!["_"], "add a `_ =>` arm".to_string())
                    } else if missing.len() == 1 {
                        (
                            vec![missing[0].as_str()],
                            format!("add an arm for `{}`", missing[0]),
                        )
                    } else {
                        (
                            missing.iter().map(String::as_str).collect(),
                            format!("add arms for {}", listed(&missing, "and")),
                        )
                    };
                let mut arms = String::new();
                for (i, pattern) in patterns.iter().enumerate() {
                    if i == 0 && close.is_some() {
                        arms.push('\n');
                    }
                    arms.push_str(&indent);
                    arms.push_str(pattern);
                    arms.push_str(" => todo\n");
                }
                if let Some(close) = close {
                    arms.push_str(&close);
                }
                d.with_fix(unsafe_fix(&message, insert, &arms))
            }
            DiagnosticKind::UnreachableArm {
                at,
                alternative,
                covered_by,
                remove,
            } => {
                let what = if alternative { "alternative" } else { "arm" };
                let d = Diagnostic::coded(code, at, format!("unreachable {what}"));
                match covered_by {
                    Some(arm) => d.with_secondary(arm, "this arm covers it"),
                    None => d,
                }
                .with_fix(Fix {
                    message: format!("remove the {what}"),
                    safe: false,
                    edits: part_edits(&remove, ""),
                })
            }
            DiagnosticKind::RedundantSemicolon { at, remove, space } => {
                let warning = Diagnostic::coded(code, at, "unnecessary `;`");
                match remove {
                    Some(remove) => warning.with_fix(safe_fix(
                        "remove the `;`",
                        remove,
                        if space { " " } else { "" },
                    )),
                    None => warning,
                }
            }
            DiagnosticKind::AlwaysMatches { keyword, at, plain } => match (keyword, plain) {
                (Unwrap::Let, _) => unreachable!("a `let` with no `else` reports E0174, not E0131"),
                (
                    keyword,
                    Plain::Result {
                        ty,
                        operand,
                        name,
                        optional,
                        mutable,
                        pass_up,
                    },
                ) => {
                    let d = Diagnostic::coded(
                        code,
                        at,
                        format!(
                            "`{}` on a result needs `Ok(...)` or `Err(...)`",
                            keyword.word()
                        ),
                    )
                    .with_label(format!("this binds the whole `{ty}`"))
                    .with_secondary(operand, format!("this is `{ty}`"));
                    if optional {
                        let why = match keyword {
                            Unwrap::WhileLet | Unwrap::LetChain { is_while: true } => {
                                "to stop at the end"
                            }
                            Unwrap::IfLet | Unwrap::LetChain { is_while: false } => {
                                "to skip `None`"
                            }
                            Unwrap::LetElse => "to run the `else` on `None`",
                            Unwrap::Let | Unwrap::Is => unreachable!(),
                        };
                        let extra = match pass_up {
                            Some(op) => match keyword {
                                Unwrap::WhileLet | Unwrap::LetChain { is_while: true } => {
                                    format!(", or pass it up: `while let {name} = {op}`")
                                }
                                Unwrap::IfLet | Unwrap::LetChain { is_while: false } => {
                                    format!(", or pass it up: `if let {name} = {op}`")
                                }
                                Unwrap::LetElse => {
                                    format!(", or pass it up: `let {name} = {op} else {{ ... }}`")
                                }
                                Unwrap::Let | Unwrap::Is => unreachable!(),
                            },
                            None => String::new(),
                        };
                        if mutable {
                            d.with_help(format!(
                                "bind with `let Ok(Some({name})) = ... else {{ ... }}` without `mut` {why}, or `let Ok({name}) = ...` to keep `None`{extra}"
                            ))
                        } else {
                            d.with_help(format!(
                                "write `Ok(Some({name}))` {why}, or `Ok({name})` to keep `None`{extra}"
                            ))
                        }
                    } else if mutable {
                        match pass_up {
                            Some(op) => d.with_help(format!(
                                "bind with `let Ok({name}) = ... else {{ ... }}` without `mut`, use `match`, or pass it up: `let {name} = {op}`"
                            )),
                            None => d.with_help(format!(
                                "bind with `let Ok({name}) = ... else {{ ... }}` without `mut`, or use `match`"
                            )),
                        }
                    } else {
                        let d = d.with_fix(safe_fix(
                            &format!("to ignore a failure on purpose, write `Ok({name})`"),
                            at,
                            &format!("Ok({name})"),
                        ));
                        match pass_up {
                            Some(op) => {
                                d.with_help(format!("or pass it up: `let {name} = {op}`"))
                            }
                            None => d,
                        }
                    }
                }
                (Unwrap::IfLet | Unwrap::LetElse, plain) => {
                    let d = Diagnostic::coded(
                        code,
                        at,
                        format!("`{}` always matches here", keyword.word()),
                    );
                    match plain {
                        Plain::No => d.with_help("use `match`"),
                        Plain::Let => d.with_help("use a plain `let`"),
                        Plain::RemoveElse { span, safe } => {
                            let message = "remove the `else` block";
                            d.with_fix(if safe {
                                safe_fix(message, span, "")
                            } else {
                                unsafe_fix(message, span, "")
                            })
                        }
                        Plain::Result { .. } => unreachable!(),
                    }
                }
                (Unwrap::WhileLet | Unwrap::LetChain { is_while: true }, _) => Diagnostic::coded(
                    code,
                    at,
                    "`while let` always matches here, so the pattern never ends the loop",
                ),
                (Unwrap::Is, _) => Diagnostic::coded(code, at, "`is` always matches here"),
                (Unwrap::LetChain { is_while: false }, _) => {
                    Diagnostic::coded(code, at, "`if let` always matches here")
                }
            },
            DiagnosticKind::ForeignRange { form, at } => match form {
                ForeignRange::Exclusive { start, end, remove } => {
                    let start = start.as_deref().unwrap_or("start");
                    let end = end.as_deref().unwrap_or("end");
                    let d = Diagnostic::coded(
                        code,
                        at,
                        "Sisu uses `..` for exclusive ranges, not `..<`",
                    );
                    match remove {
                        Some(lt) => d.with_fix(safe_fix("remove the `<`", lt, "")),
                        None => d.with_help(format!("write `{start}..{end}`")),
                    }
                }
                ForeignRange::Colon {
                    base,
                    base_place,
                    start,
                    end,
                    whole,
                } => {
                    let negative = [&start, &end]
                        .into_iter()
                        .flatten()
                        .any(|b| matches!(b, ColonBound::Negative));
                    if negative {
                        // No fix and no rewrite: the parser cannot see the type of `base`, which
                        // counts bytes for a string, and a bound can change `base`.
                        let head = "Sisu has no negative index";
                        let message = match base.filter(|_| base_place) {
                            Some(base) => format!("{head}: count from `{base}.len()`"),
                            None => head.to_string(),
                        };
                        Diagnostic::coded(code, at, message)
                    } else {
                        let text = |b: Option<ColonBound>| match b {
                            Some(ColonBound::Plain(Some(text))) => Some(text),
                            Some(ColonBound::Plain(None)) => None,
                            _ => Some(String::new()),
                        };
                        let (message, help) = match (base, start, end) {
                            (_, None, None) => ("Sisu has no `[:]` slice syntax", None),
                            (Some(base), start, end) => (
                                "Sisu uses `..` for slices, not `:`",
                                match (text(start), text(end)) {
                                    (Some(s), Some(e)) => Some(format!("write `{base}[{s}..{e}]`")),
                                    _ => None,
                                },
                            ),
                            (None, _, _) => ("Sisu uses `..` for slices, not `:`", None),
                        };
                        let d = Diagnostic::coded(code, at, message);
                        let d = match help {
                            Some(help) => d.with_help(help),
                            None => d,
                        };
                        match whole {
                            Some(whole) => d.with_fix(safe_fix("remove the `[:]`", whole, "")),
                            // The parser cannot see the type of `base`: on a string, `..` counts
                            // bytes where Python counts characters; a bound past the end stops
                            // the program where Python stops at the end.
                            None => d.with_fix(unsafe_fix("write `..`", at, "..")),
                        }
                    }
                }
                ForeignRange::Ellipsis { start, end } => {
                    let start = start.as_deref().unwrap_or("start");
                    let end = end.as_deref().unwrap_or("end");
                    Diagnostic::coded(code, at, "Sisu has no `...` range operator").with_help(
                        format!(
                            "write `{start}..={end}` to include `{end}`, or `{start}..{end}` to leave it out"
                        ),
                    )
                }
            },
            DiagnosticKind::NegativeIndex { at, base, offset } => {
                let help = match (base, offset) {
                    (Some(base), Some(offset)) => format!(
                        "arrays use zero-based indices; write `{base}[{base}.len() - {offset}]`"
                    ),
                    _ => "arrays use zero-based indices; count from `len()`".to_string(),
                };
                Diagnostic::coded(code, at, "Sisu has no negative array index").with_help(help)
            }
            DiagnosticKind::RangeBoundMissing {
                start,
                inclusive,
                end,
                at,
            } => {
                let start = start.as_deref().unwrap_or("start");
                let end = end.as_deref().unwrap_or("end");
                let op = if inclusive { "..=" } else { ".." };
                Diagnostic::coded(code, at, "a range pattern needs a start and an end")
                    .with_help(format!("write `{start}{op}{end}`"))
            }
            DiagnosticKind::ArmSplit { at, join } => {
                let d = Diagnostic::coded(code, at, "an arm continues on the line above");
                match join {
                    Some(join) => d.with_fix(safe_fix("join it to the line above", join, " ")),
                    None => d,
                }
            }
            DiagnosticKind::InterpolatedPattern { at } => {
                Diagnostic::coded(code, at, "a pattern takes no interpolation")
            }
            DiagnosticKind::BadRange { form, at } => match form {
                BadRange::Type => {
                    Diagnostic::coded(code, at, "a range pattern takes an integer type or `char`")
                }
                BadRange::Empty => Diagnostic::coded(code, at, "this range matches no value"),
            },
            DiagnosticKind::AlternativeBindings { name, at } => Diagnostic::coded(
                code,
                at,
                format!("`{name}` is bound in one alternative but not the other"),
            ),
            DiagnosticKind::BreakValueNotLoop {
                keyword,
                at,
                loop_at,
            } => Diagnostic::coded(code, at, format!("`break` with a value in a `{keyword}`"))
                .with_secondary(loop_at, format!("this `{keyword}` has no value"))
                .with_help(
                    "only `loop` gives a value through `break`; assign to a variable declared before the loop instead",
                ),
            DiagnosticKind::LabelClash {
                name,
                at,
                declared,
                form,
            } => {
                let (message, span, help) = match form {
                    ClashForm::Name { kind, .. } => (
                        format!(
                            "loop label `{name}` has the same name as the {} `{name}`",
                            kind.word()
                        ),
                        at,
                        "rename the loop label".to_string(),
                    ),
                    ClashForm::Operator { next } => (
                        format!("`{name}` is a loop label here, so it cannot start a value"),
                        at.to(next),
                        format!(
                            "the value of `break {name}` comes after the loop label; if `{name}` also names a value, rename the loop label"
                        ),
                    ),
                    ClashForm::Call { bracket, ref text } => (
                        format!("`{name}` is a loop label here, so `(` cannot call it"),
                        at.to(bracket),
                        format!(
                            "to give a value in parentheses, put a space after the loop label: `break {name} {text}`; if `{name}` also names a function, rename the loop label"
                        ),
                    ),
                    ClashForm::Index { bracket, ref text } => (
                        format!("`{name}` is a loop label here, so `[` cannot index it"),
                        at.to(bracket),
                        format!(
                            "to give an array as the value, put a space after the loop label: `break {name} {text}`; if `{name}` also names an array, rename the loop label"
                        ),
                    ),
                };
                let d = Diagnostic::coded(code, span, message)
                    .with_secondary(declared, "loop label declared here");
                match form {
                    ClashForm::Name {
                        kind,
                        declared: Some(at),
                    } => d.with_secondary(at, format!("the {} is declared here", kind.word())),
                    _ => d,
                }
                .with_help(help)
            }
            DiagnosticKind::LabelReused { name, at, outer } => Diagnostic::coded(
                code,
                at,
                format!("loop label `{name}` is already used by an enclosing loop"),
            )
            .with_secondary(outer, "the enclosing loop's label")
            .with_help("rename one of the loop labels"),
            DiagnosticKind::MissingLabel {
                name,
                keyword,
                at,
                suggestion,
                wrap,
            } => {
                let d = Diagnostic::coded(
                    code,
                    at,
                    format!("no loop label `{name}` around this `{keyword}`"),
                );
                match suggestion {
                    Some(name) => similar_label(
                        d,
                        at,
                        Some(Suggestion {
                            kind: Definition::LoopLabel,
                            name,
                        }),
                        wrap,
                    ),
                    None => d.with_help("`continue` takes no value"),
                }
            }
            DiagnosticKind::LabelNotOnLoop { at, next } => {
                Diagnostic::coded(code, at, "only a loop can take a loop label")
                    .with_secondary(next, "this is not `loop`, `while` or `for`")
                    .with_help("write the loop label before a loop, or delete it")
            }
            DiagnosticKind::UnnamedLabel { at, remove } => {
                Diagnostic::coded(code, at, "a loop label needs a name")
                    .with_fix(safe_fix("delete `_: `", remove, ""))
            }
            DiagnosticKind::UnusedLabel { name, at, remove } => {
                Diagnostic::coded(code, at, format!("loop label `{name}` is never used"))
                    .with_help("delete the loop label, or name it in a `break` or `continue`")
                    .with_fix(safe_fix("delete the loop label", remove, ""))
            }
            DiagnosticKind::WhileTrue { at, fix } => {
                let d = Diagnostic::coded(code, at, "this `while` has the condition `true`")
                    .with_label("the condition never ends the loop")
                    .with_help("write an endless loop as `loop`");
                if fix {
                    d.with_fix(safe_fix("write `loop`", at, "loop"))
                } else {
                    d
                }
            }
            DiagnosticKind::UnconditionalRecursion {
                kind,
                name,
                at,
                calls,
            } => {
                let d = Diagnostic::coded(
                    code,
                    at,
                    format!("{} `{name}` calls itself on every path", kind.word()),
                )
                .with_label("cannot return without calling itself")
                .with_help(format!(
                    "give `{name}` a path that returns without calling itself, such as a base case; to repeat forever, write a `loop` in its body"
                ));
                calls
                    .into_iter()
                    .fold(d, |d, call| d.with_secondary(call, "calls itself here"))
            }
            DiagnosticKind::UnchangedLoopCondition { at, names, lets } => {
                // The other names can never be written, so only a `let` is worth changing.
                let leave = if lets.is_empty() {
                    format!(
                        "{} can't change, so leave the loop with `break`",
                        listed(&names, "and")
                    )
                } else {
                    format!("change {} in the loop or leave it with `break`", listed(&lets, "or"))
                };
                Diagnostic::coded(code, at, "the condition of this `while` never changes")
                    .with_label(format!(
                        "nothing in the loop changes {}",
                        listed(&names, "or")
                    ))
                    .with_help(format!(
                        "{leave}; write `if` to run the body once, or `loop` to run it forever"
                    ))
            }
            DiagnosticKind::UnusedItem {
                kind,
                name,
                at,
                named,
                uses,
            } => unused_name(code, kind, &name, at, None, named, uses),
            DiagnosticKind::UnusedMember {
                kind,
                name,
                at,
                shown,
                uses,
            } => unused_name(code, kind, &name, at, shown, None, uses),
            DiagnosticKind::UnusedBlock { name, at, uses } => {
                let d = Diagnostic::coded(
                    code,
                    at,
                    format!("the `extend` block of `{name}` is never used"),
                )
                .with_label("never used")
                .with_help("delete it");
                cite_uses(d, uses)
            }
            DiagnosticKind::UnusedVariable {
                param,
                name,
                at,
                fix,
            } => {
                let kind = if param { "parameter" } else { "variable" };
                let d = Diagnostic::coded(code, at, format!("{kind} `{name}` is never read"))
                    .with_label("never read");
                if fix.is_empty() {
                    d.with_help(format!("if this is on purpose, name it `_{name}`"))
                } else {
                    let edits = fix.into_iter().map(|span| Edit {
                        span,
                        replacement: "_".to_string(),
                    });
                    d.with_fix(Fix {
                        message: format!("replace `{name}` with `_`"),
                        safe: true,
                        edits: edits.collect(),
                    })
                }
            }
            DiagnosticKind::TypeArguments { name, at, form } => match form {
                ArgumentsForm::Count { want, found } => {
                    let s = if want == 1 { "" } else { "s" };
                    let were = if found == 1 { "was" } else { "were" };
                    Diagnostic::coded(
                        code,
                        at,
                        format!("`{name}` takes {want} type argument{s}, but {found} {were} given"),
                    )
                }
                ArgumentsForm::Missing { params } => {
                    let s = if params.len() == 1 { "" } else { "s" };
                    let each = params
                        .iter()
                        .map(|p| format!("`{p}`"))
                        .collect::<Vec<_>>()
                        .join(", ");
                    Diagnostic::coded(code, at, format!("`{name}` needs its type argument{s}"))
                        .with_help(format!("write `{name}<...>` with a type for {each}"))
                }
                ArgumentsForm::NotGeneric { safe } => {
                    Diagnostic::coded(code, at, format!("`{name}` takes no type arguments"))
                        .with_fix(Fix {
                            message: "remove the type arguments".to_string(),
                            safe,
                            edits: vec![Edit {
                                span: at,
                                replacement: String::new(),
                            }],
                        })
                }
                ArgumentsForm::Value { compare } => {
                    let d = Diagnostic::coded(code, at, format!("`{name}` is not generic"));
                    match compare {
                        Some(compare) => d.with_help(format!("to compare, write `({compare})`")),
                        None => d,
                    }
                }
                ArgumentsForm::Variant { instead } => {
                    let d = Diagnostic::coded(code, at, format!("`{name}` takes no type arguments"));
                    match instead {
                        Some(instead) => d.with_help(format!("write `{instead}`")),
                        None => d,
                    }
                }
            },
            DiagnosticKind::TypeArgument { ty, at } => {
                Diagnostic::coded(code, at, format!("`{ty}` cannot be a type argument"))
            }
            DiagnosticKind::ParamLacks {
                ty,
                op,
                at,
                add,
            } => {
                let d = Diagnostic::coded(code, at, format!("`{ty}` has no `{op}`"))
                    .with_label(format!("this has type `{ty}`"));
                match add {
                    Some(add) => d.with_help(add.help()),
                    None => d,
                }
            }
            DiagnosticKind::InstantiationCycle {
                name,
                at,
                instance,
                through,
                reach,
                choice,
                grows,
            } => {
                let d = through.into_iter().fold(
                    Diagnostic::coded(
                        code,
                        at,
                        format!("`{name}` instantiates itself without end"),
                    )
                    .with_label(instance.label()),
                    |d, (site, hop)| {
                        let text = match hop {
                            Hop::Instantiates(instance) => {
                                format!("which instantiates `{instance}`")
                            }
                            Hop::Calls {
                                by,
                                method,
                                interface,
                            } => match by {
                                None => {
                                    format!("which may call `{method}` through `{interface}`")
                                }
                                Some(by) => format!(
                                    "{} here may call `{method}` through `{interface}`",
                                    by.subject()
                                ),
                            },
                        };
                        d.with_secondary(site, text)
                    },
                );
                let reach = reach.map(|(i, by)| {
                    let lead = by.call_through(&i).unwrap_or_default();
                    format!("{lead}a call through `{i}` counts as reaching every conformance to `{i}`")
                });
                let choice = choice.map(|ty| {
                    format!(
                        "the check is cautious: `{ty}` counts as each choice that a conformance makes, unless the check can show that it is impossible"
                    )
                });
                let grows = grows.map(|(instance, held_by)| match held_by {
                    Some(operand) => format!("`{operand}` holds `{instance}`, whose argument grows"),
                    None => format!("The argument of `{instance}` grows"),
                });
                let help: Vec<String> = reach.into_iter().chain(choice).collect();
                if help.is_empty() {
                    d
                } else {
                    let help = help.join("; ");
                    d.with_help(match grows {
                        Some(grows) => format!("{help}. {grows}"),
                        None => help,
                    })
                }
            }
            DiagnosticKind::ConformanceTooDeep {
                interface,
                root,
                limit,
                holder,
                at,
            } => Diagnostic::coded(
                code,
                at,
                format!("the check of `{interface}` for `{root}` stopped after {limit} nested types"),
            )
            .with_label(format!("`{holder}` is {limit} types deep here"))
            .with_help("a type that nests this deep may instantiate itself without end"),
            DiagnosticKind::NanComparison {
                ty,
                at,
                negated,
                fix,
            } => {
                let always = if negated { "true" } else { "false" };
                let d = Diagnostic::coded(
                    code,
                    at,
                    format!("comparison with `{ty}.nan` is always {always}"),
                )
                .with_help("`nan` is not equal to any number, itself included; test for it with `is_nan()`");
                match fix {
                    Some(NanFix { other, wrap }) => {
                        let (open, close) = if wrap { ("(", ")") } else { ("", "") };
                        let test = format!("{close}.is_nan()");
                        let not = if negated { "!" } else { "" };
                        let mut edits = if other.start() == at.start() {
                            // `other == f64.nan`: the rest of the comparison becomes the call.
                            vec![
                                Edit {
                                    span: Span::new(at.start(), at.start()),
                                    replacement: format!("{not}{open}"),
                                },
                                Edit {
                                    span: Span::new(other.end(), at.end()),
                                    replacement: test,
                                },
                            ]
                        } else {
                            // `f64.nan == other`: what comes before `other` is dropped.
                            vec![
                                Edit {
                                    span: Span::new(at.start(), other.start()),
                                    replacement: format!("{not}{open}"),
                                },
                                Edit {
                                    span: Span::new(other.end(), other.end()),
                                    replacement: test,
                                },
                            ]
                        };
                        // `x == f64.nan` writes nothing before `x`.
                        edits.retain(|e| e.span.start() != e.span.end() || !e.replacement.is_empty());
                        d.with_fix(Fix {
                            message: "test it with `is_nan()`".to_string(),
                            safe: true,
                            edits,
                        })
                    }
                    None => d,
                }
            }
        }
    }
}

/// The edit that writes a `\` at `at`.
fn backslash(at: usize) -> Edit {
    Edit {
        span: Span::new(at, at),
        replacement: "\\".to_string(),
    }
}

/// The help that lists a class's `fields` in declaration order.
fn field_order(fields: &[String]) -> String {
    let names: Vec<_> = fields.iter().map(|f| format!("`{f}`")).collect();
    format!("name the fields in declaration order: {}", names.join(", "))
}

/// A value as a message names it: its `path` in backticks, or "this value" when it has none.
fn named(path: Option<String>) -> String {
    path.map_or_else(|| "this value".to_string(), |path| format!("`{path}`"))
}

/// The fix that replaces the gap of `join` with a space: `message`, or `unsafe_message` when `join`
/// is not safe.
fn join_fix(message: &str, unsafe_message: &str, join: Join) -> Fix {
    Fix {
        message: if join.safe { message } else { unsafe_message }.to_string(),
        safe: join.safe,
        edits: vec![Edit {
            span: join.gap,
            replacement: " ".to_string(),
        }],
    }
}

/// `d`, with the unsafe fix that replaces the name at `at` with `suggestion`, if there is one.
fn similar(d: Diagnostic, at: Span, suggestion: Option<Suggestion>) -> Diagnostic {
    let Some(Suggestion { kind, name }) = suggestion else {
        return d;
    };
    d.with_fix(unsafe_fix(&similar_message(kind, &name), at, &name))
}

/// The message of the fix that `similar` and `similar_label` give.
fn similar_message(kind: Definition, name: &str) -> String {
    format!(
        "{} {} with a similar name exists: `{name}`",
        kind.article(),
        kind.word()
    )
}

/// `similar`, except that with `wrap`, the start of the `break` that the name at `at` labels, the
/// fix also writes `(` there and `)` after the name: the `break` ends a head, so without the
/// parentheses it would take the `{` after it as its value.
fn similar_label(
    d: Diagnostic,
    at: Span,
    suggestion: Option<Suggestion>,
    wrap: Option<usize>,
) -> Diagnostic {
    let (Some(Suggestion { kind, name }), Some(start)) = (&suggestion, wrap) else {
        return similar(d, at, suggestion);
    };
    let mut fix = unsafe_fix(&similar_message(*kind, name), at, &format!("{name})"));
    fix.edits.insert(
        0,
        Edit {
            span: Span::new(start, start),
            replacement: "(".to_string(),
        },
    );
    d.with_fix(fix)
}

/// Whether `c` is a character the user cannot see.
pub(crate) fn invisible(c: char) -> bool {
    c.is_whitespace() || c.is_control() || is_format(c)
}

/// `c` as a message names it: a character the user cannot see by its code point, not printed.
fn shown(c: char) -> String {
    if invisible(c) {
        format!("U+{:04X}", u32::from(c))
    } else {
        format!("`{c}`")
    }
}

/// Whether `c` is in Unicode category Cf (format). Neither the standard library nor a dependency
/// has the category, so these are the Cf ranges of Unicode 17.0 (`DerivedGeneralCategory.txt`),
/// the `char::UNICODE_VERSION` of the pinned toolchain. Recheck the list on a toolchain upgrade;
/// a new Cf character prints raw until it is extended. `core` has a private
/// `char::is_format_control`; replace the list with it if it is ever stabilized.
fn is_format(c: char) -> bool {
    matches!(c,
        '\u{AD}' | '\u{600}'..='\u{605}' | '\u{61C}' | '\u{6DD}' | '\u{70F}'
        | '\u{890}'..='\u{891}' | '\u{8E2}' | '\u{180E}' | '\u{200B}'..='\u{200F}'
        | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{206F}'
        | '\u{FEFF}' | '\u{FFF9}'..='\u{FFFB}' | '\u{110BD}' | '\u{110CD}'
        | '\u{13430}'..='\u{1343F}' | '\u{1BCA0}'..='\u{1BCA3}' | '\u{1D173}'..='\u{1D17A}'
        | '\u{E0001}' | '\u{E0020}'..='\u{E007F}')
}

/// The safe fix `message` that replaces `span` with `replacement`.
fn safe_fix(message: &str, span: Span, replacement: &str) -> Fix {
    Fix {
        safe: true,
        ..unsafe_fix(message, span, replacement)
    }
}

/// The last byte of a spec that ends in `?`, which is one ASCII byte.
fn last_byte(spec: Span) -> Span {
    Span::new(spec.end() - 1, spec.end())
}

/// The E0160 label for `this`, which names the kinds it holds inline: `enums` and `structs` are
/// their words. A type that holds neither gets no label.
fn held_label(
    this: &str,
    holds: payload_limit::Holds,
    enums: &str,
    structs: &str,
) -> Option<String> {
    let held = match (holds.enums, holds.structs) {
        (true, true) => format!("{enums} and {structs}"),
        (true, false) => enums.to_string(),
        (false, true) => structs.to_string(),
        (false, false) => return None,
    };
    Some(format!("{this} holds {held} inline"))
}

/// The edits of a removal that keeps the comments in it: `parts` are from `removal_parts`. The
/// first part takes `replacement`, and each other part takes nothing.
fn part_edits(parts: &[Span], replacement: &str) -> Vec<Edit> {
    parts
        .iter()
        .enumerate()
        .map(|(i, &span)| Edit {
            span,
            replacement: if i == 0 { replacement } else { "" }.to_string(),
        })
        .collect()
}

fn unsafe_fix(message: &str, span: Span, replacement: &str) -> Fix {
    Fix {
        message: message.to_string(),
        safe: false,
        edits: vec![Edit {
            span,
            replacement: replacement.to_string(),
        }],
    }
}

/// `d`, an E0001 on `name`, with the labels and fixes of its `cause`. With `element`, the write is
/// to an element or a `push`, and `d` carries its own label.
fn immutable_cause(d: Diagnostic, name: &str, element: bool, cause: &Immutable) -> Diagnostic {
    match *cause {
        Immutable::Let {
            declared,
            redeclared,
        } => if element {
            d
        } else {
            d.with_label("cannot assign twice")
        }
        .with_secondary(
            declared,
            if redeclared {
                format!("`{name}` is redeclared here with `let`")
            } else {
                "declared with `let` here".to_string()
            },
        )
        .with_fix(insert_mut("declare it with `let mut`", declared)),
        Immutable::Param { declared } => d
            .with_secondary(declared, "declared as a parameter here")
            .with_help(format!(
                "copy it into a variable: `let mut {name} = {name}`"
            )),
        Immutable::MoveParam { declared } => d
            .with_secondary(declared, "declared as a `move` parameter here")
            .with_help(format!("rebind it: `let mut {name} = move {name}`")),
        Immutable::MoveSelf { declared } => d
            .with_secondary(declared, "declared with `move self` here")
            .with_help(MOVE_SELF_HELP),
        Immutable::Unwrapped { keyword, declared } => {
            d.with_secondary(declared, format!("bound by `{keyword}` here"))
        }
        Immutable::Constant { declared } => if element {
            d
        } else {
            d.with_label("cannot assign")
        }
        .with_secondary(declared, "declared with `const` here"),
        Immutable::StructSelf(take) => take_self(d, take),
    }
}

/// The help of W0016 for a copy. The root `root` cannot change for the reason `cause` gives, or
/// can change when there is none. `place` is the place that the copy holds, when it is more than
/// the root: then the help says that the place cannot change. A `hidden` root has the name of the
/// copy, so the copy hides it. Then a root that is a `let` or can change gets no advice that
/// names it. A field and a constant give none: a class step is not a copy, and a constant of a
/// struct or an array is E0085.
pub(crate) fn copy_help(
    cause: Option<&Immutable>,
    root: &str,
    place: Option<&str>,
    hidden: bool,
) -> Option<String> {
    if hidden && matches!(cause, None | Some(Immutable::Let { .. })) {
        return Some("delete the write".to_string());
    }
    let so =
        |here: &str| place.map_or(String::new(), |p| format!(", so `{p}` cannot change{here}"));
    Some(match cause {
        None => "write to the place itself, not to the copy".to_string(),
        Some(Immutable::Let { .. }) => format!(
            "`{root}` is a `let`{}: delete the write, or make `{root}` a `let mut` and write to the place",
            so("")
        ),
        Some(Immutable::Param { .. }) => format!(
            "`{root}` is a plain parameter{}: delete the write, or return the changed copy",
            so(" here")
        ),
        Some(Immutable::MoveParam { .. }) => format!(
            "`{root}` is a `move` parameter{}: delete the write, or rebind it with `let mut {root} = move {root}`",
            so(" here")
        ),
        Some(Immutable::MoveSelf { .. }) => format!(
            "`self` is a `move self` receiver{}: delete the write, or rebind it with `let mut s = move self`",
            so(" here")
        ),
        Some(Immutable::StructSelf(_)) => format!(
            "`self` cannot change in this method{}: delete the write, or return the changed copy",
            so(" here")
        ),
        Some(Immutable::Unwrapped { keyword, .. }) => {
            format!(
                "`{root}` is bound by `{keyword}`{}: delete the write",
                so(" here")
            )
        }
        Some(Immutable::Constant { .. }) => return None,
    })
}

/// The help of a write through the plain `self` of a method that a plain `self` requirement binds.
const STRUCT_SELF_HELP: &str = "copy `self` into a `let mut` variable";

/// The help of a write through `move self`.
const MOVE_SELF_HELP: &str = "rebind it: `let mut s = move self`";

/// `d`, a report of a change through plain `self` or `move self`. It has the unsafe fix "take
/// `mut self`" for plain `self` when no requirement binds the method.
fn take_self(d: Diagnostic, take: SelfTake) -> Diagnostic {
    match take {
        SelfTake::Fix(at) => d.with_fix(unsafe_fix(
            "take `mut self`",
            Span::new(at.start(), at.start()),
            "mut ",
        )),
        SelfTake::Copy => d.with_help(STRUCT_SELF_HELP),
        SelfTake::MoveSelf => d.with_help(MOVE_SELF_HELP),
    }
}

/// Whether `ty` starts with a `"you"` sound, so it takes `"a"` instead of `"an"`.
fn starts_with_you_sound(ty: &str) -> bool {
    const PREFIXES: &[&[u8]] = &[
        b"use", b"usa", b"uri", b"url", b"uuid", b"utf", b"uti", b"unary",
    ];
    let bytes = ty.as_bytes();
    let starts = |prefix: &[u8]| {
        bytes
            .get(..prefix.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
    };
    if starts(b"eu") {
        return true;
    }
    if !starts(b"u") {
        return false;
    }
    if bytes.get(1).is_some_and(u8::is_ascii_digit) {
        return true;
    }
    if starts(b"uni") {
        return !starts(b"unid") && !starts(b"unim") && !starts(b"unin");
    }
    PREFIXES.iter().any(|prefix| starts(prefix))
}

/// The indefinite article before the type `ty`: "an" before a vowel letter, except `"you"`-sound
/// types such as `u8`, `unit`, `User`, and `Euclid`.
fn indefinite(ty: &str) -> &'static str {
    if !starts_with_you_sound(ty)
        && ty.starts_with(['a', 'e', 'i', 'o', 'u', 'A', 'E', 'I', 'O', 'U'])
    {
        "an"
    } else {
        "a"
    }
}

/// `d`, an E0169 about the root or field `name`, with the label, the secondary label and the help
/// of its `cause`.
fn mut_not_place(d: Diagnostic, name: &str, cause: &NotPlace) -> Diagnostic {
    let copy = "copy it into a `let mut` local";
    let label = match *cause {
        NotPlace::Range(slice) => format!(
            "a range index gives a new {}, not a place",
            match slice {
                SliceOf::String => "string",
                SliceOf::Array => "array",
            }
        ),
        _ => "not a place".to_string(),
    };
    let d = d.with_label(label);
    match *cause {
        NotPlace::Range(_) | NotPlace::Temporary => d,
        NotPlace::SelfValue(take) | NotPlace::Immutable(Immutable::StructSelf(take)) => {
            take_self(d, take)
        }
        NotPlace::Immutable(Immutable::Let {
            declared,
            redeclared,
        }) => d
            .with_secondary(
                declared,
                if redeclared {
                    format!("`{name}` is redeclared here with `let`")
                } else {
                    "declared with `let` here".to_string()
                },
            )
            .with_help(format!("declare `{name}` with `let mut`")),
        NotPlace::Immutable(Immutable::Param { declared }) => d
            .with_secondary(declared, "declared as a parameter here")
            .with_help(copy),
        NotPlace::Immutable(Immutable::MoveParam { declared }) => d
            .with_secondary(declared, "declared as a `move` parameter here")
            .with_help(format!("rebind it: `let mut {name} = move {name}`")),
        NotPlace::Immutable(Immutable::MoveSelf { declared }) => d
            .with_secondary(declared, "declared with `move self` here")
            .with_help(MOVE_SELF_HELP),
        NotPlace::Immutable(Immutable::Unwrapped { keyword, declared }) => d
            .with_secondary(declared, format!("bound by `{keyword}` here"))
            .with_help(copy),
        NotPlace::Immutable(Immutable::Constant { declared }) => {
            d.with_secondary(declared, "declared with `const` here")
        }
    }
}

/// The safe fix `message` that writes `mut ` before the name at `declared`.
fn insert_mut(message: &str, declared: Span) -> Fix {
    Fix {
        message: message.to_string(),
        safe: true,
        edits: vec![Edit {
            span: Span::new(declared.start(), declared.start()),
            replacement: "mut ".to_string(),
        }],
    }
}

/// Prose help for a foreign built-in type name when no in-scope type is close.
fn foreign_type_help(name: &str) -> Option<&'static str> {
    match name {
        "int" => {
            Some("Sisu has no `int`; use `i64` (or `i8`, `i16`, `i32`, `u8`, `u16`, `u32`, `u64`)")
        }
        "float" => Some("Sisu has no `float`; use `f64` or `f32`"),
        "double" => Some("Sisu has no `double`; use `f64`"),
        "str" => Some("Sisu has no `str`; use `string`"),
        "boolean" => Some("Sisu has no `boolean`; use `bool`"),
        "void" => Some("Sisu has no `void`; use `unit`, or omit the return type"),
        _ => None,
    }
}

/// Prose help for a foreign array or string member name when no real member is close.
fn foreign_member_help(owner: &str, kind: Definition, name: &str) -> Option<&'static str> {
    if owner.starts_with('[') && owner.ends_with(']') {
        match (kind, name) {
            (Definition::Method, "append") => Some("use `push` to add an element to an array"),
            (Definition::Field | Definition::Method, "length") => {
                Some("use `len()` to get the length of an array")
            }
            _ => None,
        }
    } else if owner == "string" {
        match (kind, name) {
            (Definition::Field | Definition::Method, "length") => {
                Some("use `len()` to get the byte length of a string")
            }
            _ => None,
        }
    } else {
        None
    }
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use super::*;

    /// A cycle of up to `CYCLE_SHOWN + 1` entries shows all of them: "and 1 more" is no shorter
    /// than the entry. A longer one shows `CYCLE_SHOWN` and counts the rest.
    #[test]
    fn cycle_listed_should_cut_only_a_list_two_longer_than_the_limit() {
        let names = |n: usize| -> Vec<String> { (0..n).map(|k| format!("A{k}")).collect() };
        assert_eq!(
            cycle_listed(&names(CYCLE_SHOWN + 1)),
            "`A0`, `A1`, `A2`, `A3`, `A4` and `A5`"
        );
        assert_eq!(
            cycle_listed(&names(CYCLE_SHOWN + 2)),
            "`A0`, `A1`, `A2`, `A3`, `A4` and 2 more"
        );
        assert_eq!(cycle_shown(&names(CYCLE_SHOWN + 1)).1, 0);
        assert_eq!(
            cycle_shown(&names(CYCLE_SHOWN + 2)),
            (&names(CYCLE_SHOWN)[..], 2)
        );
    }

    /// A language rule has no place to point at, so a conformance error shows it as its label.
    #[test]
    fn a_conformance_error_should_label_a_rule_that_has_no_span() {
        let d: Diagnostic = DiagnosticKind::NotConform {
            ty: "i64".to_owned(),
            interface: "Shape".to_owned(),
            at: Span::new(0, 1),
            form: NotConformForm::Any {
                origin: Some(MismatchOrigin::Condition),
            },
        }
        .into();
        assert!(d.label().is_some());
        assert_eq!(d.secondary(), []);
    }

    #[test]
    fn instances_should_write_the_singular_for_one() {
        assert_eq!(instances(0), "0 instances");
        assert_eq!(instances(1), "1 instance");
        assert_eq!(instances(34_466), "34,466 instances");
        assert_eq!(array_types(0), "0 array types");
        assert_eq!(array_types(1), "1 array type");
        assert_eq!(array_types(14_978), "14,978 array types");
        assert_eq!(units(0), "0 units");
        assert_eq!(units(1), "1 unit");
        assert_eq!(units(457_248), "457,248 units");
    }

    #[test]
    fn code_parses_both_cases() {
        assert_eq!(Code::parse("E0001"), Some(Code::AssignToImmutable));
        assert_eq!(Code::parse("e0001"), Some(Code::AssignToImmutable));
        assert_eq!(Code::parse("E9999"), None);
    }

    /// The ends of the list and a range inside it, and neighbours outside it.
    #[test]
    fn format_characters_are_category_cf() {
        for c in [
            '\u{AD}',
            '\u{200B}',
            '\u{200F}',
            '\u{202E}',
            '\u{FEFF}',
            '\u{E0001}',
            '\u{E007F}',
        ] {
            assert!(is_format(c), "{c:?}");
        }
        for c in [
            'a',
            '\u{AC}',
            '\u{AE}',
            '\u{2010}',
            '\u{E0002}',
            '\u{E0080}',
            '\u{3042}',
        ] {
            assert!(!is_format(c), "{c:?}");
        }
    }

    #[test]
    fn codes_round_trip() {
        let mut seen = std::collections::HashSet::new();
        for &code in Code::ALL {
            let text = code.as_str();
            let (series, digits) = text.split_at(1);
            assert!(
                matches!(series, "E" | "W")
                    && digits.len() == 4
                    && digits.bytes().all(|b| b.is_ascii_digit()),
                "{text}"
            );
            assert_eq!(Code::parse(text), Some(code));
            assert!(seen.insert(text), "{text} is used twice");
        }
    }

    #[test]
    fn indefinite_should_pick_a_before_you_sound_types() {
        let unchanged = [
            ("u8?", "a"),
            ("unit?", "a"),
            ("Box?", "a"),
            ("Upload?", "an"),
            ("Update?", "an"),
            ("Upper?", "an"),
            ("Undo?", "an"),
            ("Uninit?", "an"),
            ("Unidentified?", "an"),
            ("Unimplemented?", "an"),
            ("Unavailable?", "an"),
            ("U?", "an"),
            ("E?", "an"),
            ("i64?", "an"),
            ("Option<i64>?", "an"),
        ];
        for (ty, want) in unchanged {
            assert_eq!(indefinite(ty), want, "{ty}, unchanged");
        }
        for ty in [
            "User?", "Unit?", "Unique?", "Union?", "Url?", "Uuid?", "Utf8?", "Util?", "Unary?",
            "Euclid?",
        ] {
            assert_eq!(indefinite(ty), "a", "{ty}");
        }
    }
}
