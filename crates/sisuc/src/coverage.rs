//! Pre-monomorphization numbering, git diff scoping, and coverage evaluation.

use std::path::Path;
use std::process::Command;

use crate::source::{LineIndex, Span};
use crate::tir::{self, Program};

/// Every runtime outcome tracked by `sisu verify` coverage.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum CoverageKind {
    FnEntry,
    IfThen,
    IfElse,
    LetElseMatch,
    LetElseDiverge,
    MatchArm,
    MatchGuardFalse,
    LoopBody,
    LoopExit,
    LogicalRhs,
    LogicalShortCircuit,
    CoalesceSome,
    CoalesceFallback,
    OptionalChainSome,
    OptionalChainNone,
    CompareChainContinue,
    CompareChainShortCircuit,
}

impl CoverageKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            CoverageKind::FnEntry => "fn_entry",
            CoverageKind::IfThen => "if_then",
            CoverageKind::IfElse => "if_else",
            CoverageKind::LetElseMatch => "let_else_match",
            CoverageKind::LetElseDiverge => "let_else_diverge",
            CoverageKind::MatchArm => "match_arm",
            CoverageKind::MatchGuardFalse => "match_guard_false",
            CoverageKind::LoopBody => "loop_body",
            CoverageKind::LoopExit => "loop_exit",
            CoverageKind::LogicalRhs => "logical_rhs",
            CoverageKind::LogicalShortCircuit => "logical_short_circuit",
            CoverageKind::CoalesceSome => "coalesce_some",
            CoverageKind::CoalesceFallback => "coalesce_fallback",
            CoverageKind::OptionalChainSome => "optional_chain_some",
            CoverageKind::OptionalChainNone => "optional_chain_none",
            CoverageKind::CompareChainContinue => "compare_chain_continue",
            CoverageKind::CompareChainShortCircuit => "compare_chain_short_circuit",
        }
    }
}

/// One numbered coverage slot in `@__sisu_cov`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CoveragePoint {
    pub(crate) id: u32,
    pub(crate) span: Span,
    pub(crate) body_span: Option<Span>,
    pub(crate) header_span: Option<Span>,
    pub(crate) kind: CoverageKind,
}

/// All coverage points numbered before monomorphization.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct CoverageMap {
    pub(crate) points: Vec<CoveragePoint>,
    closures: Vec<tir::FuncId>,
}

/// Scope checked by `sisu verify` coverage evaluation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CoverageScope {
    Diff(String),
    File,
}

/// Resolved git diff scope and sorted hunks for one source file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ResolvedScope {
    pub(crate) scope: CoverageScope,
    pub(crate) since: Option<String>,
    modified: Vec<(usize, usize)>,
    deleted: Vec<usize>,
}

impl ResolvedScope {
    fn file() -> ResolvedScope {
        ResolvedScope {
            scope: CoverageScope::File,
            since: None,
            modified: Vec::new(),
            deleted: Vec::new(),
        }
    }

    fn overlaps(&self, lo: usize, hi: usize) -> bool {
        debug_assert!(lo >= 1, "coverage line numbers should be 1-based");
        // Modified hunks are disjoint and sorted, so `end` grows with `start`.
        let mod_idx = self.modified.partition_point(|&(_, end)| end < lo);
        if self
            .modified
            .get(mod_idx)
            .is_some_and(|&(start, _)| start <= hi)
        {
            return true;
        }
        // Pure deletion after `after` matches only when a span holds both `after` and `after + 1`.
        // Because `lo >= 1`, `partition_point` skips `0`.
        let del_idx = self.deleted.partition_point(|&after| after < lo);
        self.deleted.get(del_idx).is_some_and(|&after| after < hi)
    }
}

/// One uncovered required coverage point in source order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CoverageMiss {
    pub(crate) line: usize,
    pub(crate) column: usize,
    pub(crate) kind: CoverageKind,
    pub(crate) snippet: String,
}

/// Coverage evaluation result for `sisu verify`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CoverageReport {
    pub(crate) scope: CoverageScope,
    pub(crate) since: Option<String>,
    pub(crate) covered: usize,
    pub(crate) required: usize,
    pub(crate) pct: f64,
    pub(crate) passed: bool,
    pub(crate) misses: Vec<CoverageMiss>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hunk {
    Modified { start: usize, end: usize },
    Deleted { after: usize },
}

fn parse_hunk_header(line: &str) -> Option<Hunk> {
    let rest = line.strip_prefix("@@ ")?;
    let header = rest.split_once(" @@")?.0;
    let plus = header.split(' ').find_map(|tok| tok.strip_prefix('+'))?;
    let (start_str, count) = match plus.split_once(',') {
        Some((s, c)) => (s, c.parse::<usize>().ok()?),
        None => (plus, 1),
    };
    let start = start_str.parse::<usize>().ok()?;
    if count == 0 {
        Some(Hunk::Deleted { after: start })
    } else {
        let end = start.checked_add(count - 1)?;
        Some(Hunk::Modified { start, end })
    }
}

fn parse_hunks(diff: &str) -> (Vec<(usize, usize)>, Vec<usize>) {
    let mut modified = Vec::new();
    let mut deleted = Vec::new();
    for line in diff.lines() {
        match parse_hunk_header(line) {
            Some(Hunk::Modified { start, end }) => modified.push((start, end)),
            Some(Hunk::Deleted { after }) => deleted.push(after),
            None => {}
        }
    }
    modified.sort_unstable();
    deleted.sort_unstable();
    (modified, deleted)
}

fn git_diff_command(dir: &Path, rev: &str, file_name: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.args([
        "--literal-pathspecs",
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        "--no-color",
        "--inter-hunk-context=0",
        "--unified=0",
        "--end-of-options",
        rev,
        "--",
    ])
    .arg(file_name)
    .current_dir(dir)
    .env_remove("GIT_DIFF_OPTS");
    cmd
}

/// Resolves diff-scoped coverage against `explicit_since` or `HEAD`.
///
/// Always sets `since` to `None` when `scope` resolves to `CoverageScope::File`.
pub(crate) fn resolve_git_scope(
    file: Option<&Path>,
    explicit_since: Option<&str>,
    all_coverage: bool,
) -> Result<ResolvedScope, String> {
    let Some(file) = file.filter(|_| !all_coverage) else {
        return Ok(ResolvedScope::file());
    };
    let dir = file
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = file.file_name().map_or(file, Path::new);
    let rev = explicit_since.unwrap_or("HEAD");

    let in_repo = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .current_dir(dir)
        .output();
    match in_repo {
        Ok(out) if out.status.success() => {}
        _ if explicit_since.is_some() => {
            return Err(format!(
                "cannot resolve `--since {rev}`: not in a git repository"
            ));
        }
        _ => return Ok(ResolvedScope::file()),
    }

    let commit_rev = format!("{rev}^{{commit}}");
    let valid_rev = Command::new("git")
        .args([
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            &commit_rev,
        ])
        .current_dir(dir)
        .output();
    match valid_rev {
        Ok(out) if out.status.success() => {}
        _ if explicit_since.is_some() => {
            return Err(format!("invalid git revision `{rev}`"));
        }
        _ => return Ok(ResolvedScope::file()),
    }

    let tracked = Command::new("git")
        .args(["--literal-pathspecs", "ls-files", "--error-unmatch", "--"])
        .arg(file_name)
        .current_dir(dir)
        .output();
    match tracked {
        Ok(out) if out.status.success() => {}
        _ => return Ok(ResolvedScope::file()),
    }

    let diff = git_diff_command(dir, rev, file_name)
        .output()
        .map_err(|err| format!("failed to run `git diff`: {err}"))?;
    if !diff.status.success() {
        let stderr = String::from_utf8_lossy(&diff.stderr);
        let detail = stderr.trim();
        return Err(if detail.is_empty() {
            format!("`git diff` failed with status {}", diff.status)
        } else {
            format!("`git diff` failed: {detail}")
        });
    }
    let stdout = String::from_utf8_lossy(&diff.stdout);
    let (modified, deleted) = parse_hunks(&stdout);
    if modified.is_empty() && deleted.is_empty() {
        return Ok(ResolvedScope::file());
    }
    Ok(ResolvedScope {
        scope: CoverageScope::Diff(rev.to_owned()),
        since: Some(rev.to_owned()),
        modified,
        deleted,
    })
}

/// OR-merges per-test coverage bitmaps into one slice of length `len`.
pub(crate) fn merge_bitmaps(len: usize, bitmaps: &[&[u8]]) -> Vec<u8> {
    let mut merged = vec![0u8; len];
    for bitmap in bitmaps {
        for (dst, &src) in merged.iter_mut().zip(*bitmap) {
            *dst |= src;
        }
    }
    merged
}

fn span_lines(span: Span, source: &str, lines: &LineIndex) -> (usize, usize) {
    let lo = lines.render_line(source, span.start());
    let last = if span.end() > span.start() {
        span.end() - 1
    } else {
        span.start()
    };
    let hi = lines.render_line(source, last);
    (lo, hi.max(lo))
}

fn point_in_diff(
    point: &CoveragePoint,
    scope: &ResolvedScope,
    source: &str,
    lines: &LineIndex,
) -> bool {
    let matches = |span: Span| {
        let (lo, hi) = span_lines(span, source, lines);
        scope.overlaps(lo, hi)
    };
    point.body_span.is_some_and(matches)
        || point.header_span.is_some_and(matches)
        || matches(point.span)
}

fn line_snippet(source: &str, lines: &LineIndex, line: usize) -> String {
    let Some(start) = lines.line_start(line) else {
        return String::new();
    };
    let rest = &source[start..];
    let end = rest.find('\n').unwrap_or(rest.len());
    rest[..end].trim().to_owned()
}

/// Evaluates required coverage points in `scope` against `merged_hits`.
pub(crate) fn evaluate_coverage(
    map: &CoverageMap,
    merged_hits: &[u8],
    scope: &ResolvedScope,
    source: &str,
    lines: &LineIndex,
    min_coverage: f64,
) -> CoverageReport {
    let in_file = matches!(scope.scope, CoverageScope::File);
    let mut required = 0usize;
    let mut covered = 0usize;
    let mut misses = Vec::new();
    for point in &map.points {
        if !in_file && !point_in_diff(point, scope, source, lines) {
            continue;
        }
        required += 1;
        if merged_hits
            .get(point.id as usize)
            .is_some_and(|&hit| hit != 0)
        {
            covered += 1;
        } else {
            let (line, column) = lines.line_col(source, point.span.start());
            misses.push(CoverageMiss {
                line,
                column,
                kind: point.kind,
                snippet: line_snippet(source, lines, line),
            });
        }
    }
    // Stable sort keeps ascending `id` order for ties on the same `(line, column)`.
    misses.sort_by_key(|miss| (miss.line, miss.column));
    #[expect(
        clippy::cast_precision_loss,
        reason = "coverage point counts stay far below 2^53"
    )]
    let pct = if required == 0 {
        100.0
    } else {
        (covered as f64 * 100.0) / required as f64
    };
    CoverageReport {
        scope: scope.scope.clone(),
        since: scope.since.clone(),
        covered,
        required,
        pct,
        passed: pct >= min_coverage,
        misses,
    }
}

/// Numbers every user coverage point in `program` before `mono` runs.
pub(crate) fn number_program(program: &mut Program) -> CoverageMap {
    let mut map = CoverageMap::default();
    let user_funcs = program.prelude.funcs.min(program.functions.len());
    for f in &mut program.functions[..user_funcs] {
        if f.test.is_some() {
            continue;
        }
        if f.owner.is_none() && f.name == "main" {
            continue;
        }
        f.cover_entry = Some(push_point(
            &mut map,
            CoverageKind::FnEntry,
            f.span,
            f.cover_body,
            f.cover_header,
        ));
        walk_block(&mut map, &mut f.body);
    }
    let mut next_closure = 0;
    while next_closure < map.closures.len() {
        let id = map.closures[next_closure];
        next_closure += 1;
        let f = &mut program.functions[id.0];
        if f.prelude || f.span.in_prelude() || f.cover_entry.is_some() {
            continue;
        }
        f.cover_entry = Some(push_point(
            &mut map,
            CoverageKind::FnEntry,
            f.span,
            f.cover_body,
            f.cover_header,
        ));
        walk_block(&mut map, &mut f.body);
    }
    map.closures.clear();
    map
}

fn push_point(
    map: &mut CoverageMap,
    kind: CoverageKind,
    span: Span,
    body_span: Option<Span>,
    header_span: Option<Span>,
) -> u32 {
    let id = u32::try_from(map.points.len()).expect("coverage point count should fit in u32");
    map.points.push(CoveragePoint {
        id,
        span,
        body_span,
        header_span,
        kind,
    });
    id
}

fn kind_pair(origin: tir::CoverOrigin) -> (CoverageKind, CoverageKind) {
    match origin {
        tir::CoverOrigin::If => (CoverageKind::IfThen, CoverageKind::IfElse),
        tir::CoverOrigin::LetElse => (CoverageKind::LetElseMatch, CoverageKind::LetElseDiverge),
        tir::CoverOrigin::LogicalAnd | tir::CoverOrigin::LogicalOr => {
            (CoverageKind::LogicalRhs, CoverageKind::LogicalShortCircuit)
        }
        tir::CoverOrigin::Coalesce => (CoverageKind::CoalesceSome, CoverageKind::CoalesceFallback),
        tir::CoverOrigin::OptionalChain => (
            CoverageKind::OptionalChainSome,
            CoverageKind::OptionalChainNone,
        ),
        tir::CoverOrigin::CompareChain => (
            CoverageKind::CompareChainContinue,
            CoverageKind::CompareChainShortCircuit,
        ),
    }
}

fn number_branch(map: &mut CoverageMap, cover: &mut tir::BranchCover) {
    let (then_kind, else_kind) = kind_pair(cover.origin);
    cover.then_id = Some(push_point(
        map,
        then_kind,
        cover.then_span,
        cover.then_body,
        cover.header_span,
    ));
    cover.else_id = Some(push_point(
        map,
        else_kind,
        cover.else_span,
        cover.else_body,
        cover.header_span,
    ));
}

fn walk_block(map: &mut CoverageMap, block: &mut tir::Block) {
    for stmt in &mut block.stmts {
        walk_stmt(map, stmt);
    }
    if let Some(value) = &mut block.value {
        walk_expr(map, value);
    }
}

fn walk_stmt(map: &mut CoverageMap, stmt: &mut tir::Stmt) {
    match stmt {
        tir::Stmt::Let { local: _, init } | tir::Stmt::Expr(init) => walk_expr(map, init),
        tir::Stmt::Assign {
            place,
            value,
            span: _,
            cover,
        }
        | tir::Stmt::Append {
            place,
            value,
            cover,
        }
        | tir::Stmt::Compound {
            place,
            op: _,
            value,
            span: _,
            cover,
        }
        | tir::Stmt::Push {
            place,
            value,
            span: _,
            cover,
        } => {
            walk_place(map, place);
            for entry in cover {
                number_branch(map, entry);
            }
            walk_expr(map, value);
        }
        tir::Stmt::ForArray {
            item: _,
            iterable,
            body,
            span: _,
            cover,
        }
        | tir::Stmt::ForIter {
            item: _,
            iterable,
            body,
            spec: _,
            span: _,
            cover,
        } => {
            walk_expr(map, iterable);
            if let Some(cover) = cover {
                cover.body_id = Some(push_point(
                    map,
                    CoverageKind::LoopBody,
                    cover.span,
                    Some(cover.body_span),
                    Some(cover.header_span),
                ));
                cover.exit_id = Some(push_point(
                    map,
                    CoverageKind::LoopExit,
                    cover.span,
                    Some(cover.header_span),
                    Some(cover.header_span),
                ));
            }
            walk_block(map, body);
        }
        tir::Stmt::LetElse {
            scrutinee,
            test: _,
            else_block,
            cover,
        } => {
            walk_expr(map, scrutinee);
            if let Some(cover) = cover {
                number_branch(map, cover);
            }
            walk_block(map, else_block);
        }
    }
}

fn walk_place(map: &mut CoverageMap, place: &mut tir::Place) {
    match place {
        tir::Place::Local(_) => {}
        tir::Place::Index { base, index } => {
            walk_place(map, base);
            walk_expr(map, index);
        }
        tir::Place::Some(base) | tir::Place::StructField { base, index: _ } => {
            walk_place(map, base);
        }
    }
}

fn walk_clauses(map: &mut CoverageMap, clauses: &mut [tir::CondClause]) {
    let multi = clauses.len() > 1;
    for clause in clauses {
        walk_expr(map, clause.expr_mut());
        if multi && !clause.is_irrefutable() {
            let span = clause.expr().span;
            let cover = clause.cover_mut().get_or_insert_with(|| {
                Box::new(tir::BranchCover {
                    origin: tir::CoverOrigin::LogicalAnd,
                    then_span: span,
                    then_body: Some(span),
                    else_span: span,
                    else_body: Some(span),
                    header_span: Some(span),
                    then_id: None,
                    else_id: None,
                })
            });
            number_branch(map, cover);
        }
    }
}

fn walk_if_blocks(
    map: &mut CoverageMap,
    then_block: &mut tir::Block,
    else_block: Option<&mut tir::Block>,
) {
    walk_block(map, then_block);
    if let Some(else_block) = else_block {
        walk_block(map, else_block);
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "exhaustive match over every `tir::ExprKind` variant"
)]
fn walk_loop_header(map: &mut CoverageMap, cover: &mut tir::LoopCover, body: &mut tir::Block) {
    let body_id = push_point(
        map,
        CoverageKind::LoopBody,
        cover.span,
        Some(cover.body_span),
        Some(cover.header_span),
    );
    let exit_id = push_point(
        map,
        CoverageKind::LoopExit,
        cover.span,
        Some(cover.header_span),
        Some(cover.header_span),
    );
    cover.body_id = Some(body_id);
    cover.exit_id = Some(exit_id);
    let header_cover = Box::new(tir::BranchCover {
        origin: tir::CoverOrigin::If,
        then_span: cover.span,
        then_body: Some(cover.body_span),
        else_span: cover.span,
        else_body: Some(cover.header_span),
        header_span: Some(cover.header_span),
        then_id: Some(body_id),
        else_id: Some(exit_id),
    });
    let Some(header) = body.value.as_deref_mut() else {
        walk_block(map, body);
        return;
    };
    match &mut header.kind {
        tir::ExprKind::If {
            clauses,
            then_block,
            else_block,
            cover: slot,
        } => {
            walk_clauses(map, clauses);
            *slot = Some(header_cover);
            walk_if_blocks(map, then_block, else_block.as_deref_mut());
        }
        tir::ExprKind::IfSome {
            scrutinee: head,
            then_block,
            else_block,
            cover: slot,
            ..
        } => {
            walk_expr(map, head);
            *slot = Some(header_cover);
            walk_if_blocks(map, then_block, else_block.as_deref_mut());
        }
        tir::ExprKind::Is {
            scrutinee,
            pattern: _,
        } => walk_expr(map, scrutinee),
        tir::ExprKind::Match {
            scrutinee,
            arms,
            cover: slot,
            ..
        } => {
            walk_expr(map, scrutinee);
            *slot = Some(header_cover);
            for arm in arms {
                if let Some(guard) = &mut arm.guard {
                    walk_expr(map, guard);
                }
                walk_block(map, &mut arm.body);
            }
        }
        tir::ExprKind::Int(_)
        | tir::ExprKind::Float(_)
        | tir::ExprKind::Bool(_)
        | tir::ExprKind::Char(_)
        | tir::ExprKind::Str(_)
        | tir::ExprKind::ByteStr(_)
        | tir::ExprKind::None
        | tir::ExprKind::Unit
        | tir::ExprKind::Local(_)
        | tir::ExprKind::FuncRef { func: _, types: _ }
        | tir::ExprKind::Closure {
            func: _,
            types: _,
            captures: _,
        }
        | tir::ExprKind::Call { .. }
        | tir::ExprKind::CallValue { .. }
        | tir::ExprKind::InterfaceCall { .. }
        | tir::ExprKind::Variant { .. }
        | tir::ExprKind::Struct { .. }
        | tir::ExprKind::StructField { .. }
        | tir::ExprKind::Wrap(_)
        | tir::ExprKind::ToAny(_)
        | tir::ExprKind::DynCall { .. }
        | tir::ExprKind::Convert { .. }
        | tir::ExprKind::Print { .. }
        | tir::ExprKind::Dbg { .. }
        | tir::ExprKind::Panic(_)
        | tir::ExprKind::Assert { .. }
        | tir::ExprKind::ReadLine
        | tir::ExprKind::MainFailed { .. }
        | tir::ExprKind::TypeName(_)
        | tir::ExprKind::ArrayLit(_)
        | tir::ExprKind::ArrayFill { .. }
        | tir::ExprKind::Index { .. }
        | tir::ExprKind::Slice { .. }
        | tir::ExprKind::Len(_)
        | tir::ExprKind::Chars(_)
        | tir::ExprKind::Bytes(_)
        | tir::ExprKind::ToBytes { .. }
        | tir::ExprKind::FromBytes { .. }
        | tir::ExprKind::Words(_)
        | tir::ExprKind::Lines(_)
        | tir::ExprKind::File { .. }
        | tir::ExprKind::FromChars(_)
        | tir::ExprKind::Math { .. }
        | tir::ExprKind::Unary { .. }
        | tir::ExprKind::Move { .. }
        | tir::ExprKind::Pop { .. }
        | tir::ExprKind::Binary { .. }
        | tir::ExprKind::Interpolate { .. }
        | tir::ExprKind::Concat { .. }
        | tir::ExprKind::Compare { .. }
        | tir::ExprKind::Equal { .. }
        | tir::ExprKind::Loop { .. }
        | tir::ExprKind::Break { .. }
        | tir::ExprKind::Continue { .. }
        | tir::ExprKind::Return(_)
        | tir::ExprKind::Block(_)
        | tir::ExprKind::MutCall { .. } => walk_block(map, body),
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "exhaustive match over every `tir::ExprKind` variant"
)]
fn walk_expr(map: &mut CoverageMap, expr: &mut tir::Expr) {
    match &mut expr.kind {
        // Assert conditions and messages never emit coverage points.
        tir::ExprKind::Assert {
            at: _,
            text: _,
            kind: _,
            message: _,
        }
        | tir::ExprKind::Int(_)
        | tir::ExprKind::Float(_)
        | tir::ExprKind::Bool(_)
        | tir::ExprKind::Char(_)
        | tir::ExprKind::Str(_)
        | tir::ExprKind::ByteStr(_)
        | tir::ExprKind::None
        | tir::ExprKind::Unit
        | tir::ExprKind::ReadLine
        | tir::ExprKind::TypeName(_)
        | tir::ExprKind::Local(_)
        | tir::ExprKind::FuncRef { func: _, types: _ }
        | tir::ExprKind::Continue { depth: _ }
        | tir::ExprKind::Break {
            depth: _,
            value: None,
        }
        | tir::ExprKind::Return(None) => {}
        tir::ExprKind::MainFailed { lines, left_out } => {
            walk_expr(map, lines);
            walk_expr(map, left_out);
        }
        tir::ExprKind::Closure {
            func,
            types: _,
            captures: _,
        } => map.closures.push(*func),
        tir::ExprKind::CallValue {
            callee,
            args,
            modes: _,
        } => {
            walk_expr(map, callee);
            for arg in args {
                walk_expr(map, arg);
            }
        }
        tir::ExprKind::Call {
            func: _,
            types: _,
            args,
        }
        | tir::ExprKind::InterfaceCall {
            interface: _,
            iargs: _,
            method: _,
            types: _,
            args,
        }
        | tir::ExprKind::DynCall {
            interface: _,
            iargs: _,
            method: _,
            args,
            modes: _,
        }
        | tir::ExprKind::Struct { id: _, args }
        | tir::ExprKind::Variant {
            id: _,
            variant: _,
            args,
        }
        | tir::ExprKind::Math {
            op: _,
            operands: args,
        }
        | tir::ExprKind::ArrayLit(args)
        | tir::ExprKind::Interpolate {
            parts: args,
            formats: _,
        } => {
            for arg in args {
                walk_expr(map, arg);
            }
        }
        tir::ExprKind::Compare {
            operands,
            ops: _,
            cover,
        } => {
            for operand in operands {
                walk_expr(map, operand);
            }
            for entry in cover {
                number_branch(map, entry);
            }
        }
        tir::ExprKind::StructField {
            base: operand,
            index: _,
        }
        | tir::ExprKind::Len(operand)
        | tir::ExprKind::Chars(operand)
        | tir::ExprKind::Bytes(operand)
        | tir::ExprKind::ToBytes {
            value: operand,
            endian: _,
        }
        | tir::ExprKind::FromBytes {
            bytes: operand,
            target: _,
            endian: _,
        }
        | tir::ExprKind::Words(operand)
        | tir::ExprKind::Lines(operand)
        | tir::ExprKind::FromChars(operand)
        | tir::ExprKind::Wrap(operand)
        | tir::ExprKind::ToAny(operand)
        | tir::ExprKind::Convert {
            operand,
            wrapping: _,
        }
        | tir::ExprKind::Print { stream: _, operand }
        | tir::ExprKind::Dbg {
            at: _,
            text: _,
            operand,
        }
        | tir::ExprKind::Panic(operand)
        | tir::ExprKind::Unary { op: _, operand }
        | tir::ExprKind::Move { operand }
        | tir::ExprKind::Break {
            depth: _,
            value: Some(operand),
        }
        | tir::ExprKind::Return(Some(operand)) => walk_expr(map, operand),
        tir::ExprKind::File { op: _, args } => {
            for arg in args.iter_mut() {
                walk_expr(map, arg);
            }
        }
        tir::ExprKind::Pop { place, span: _ } => walk_place(map, place),
        tir::ExprKind::Binary {
            op: _,
            lhs,
            rhs,
            cover,
        } => {
            walk_expr(map, lhs);
            if let Some(cover) = cover {
                number_branch(map, cover);
            }
            walk_expr(map, rhs);
        }
        tir::ExprKind::Concat { lhs, rhs }
        | tir::ExprKind::Equal {
            negated: _,
            lhs,
            rhs,
        }
        | tir::ExprKind::ArrayFill {
            value: lhs,
            len: rhs,
        }
        | tir::ExprKind::Index {
            base: lhs,
            index: rhs,
        } => {
            walk_expr(map, lhs);
            walk_expr(map, rhs);
        }
        tir::ExprKind::If {
            clauses,
            then_block,
            else_block,
            cover,
        } => {
            walk_clauses(map, clauses);
            if let Some(cover) = cover {
                number_branch(map, cover);
            }
            walk_if_blocks(map, then_block, else_block.as_deref_mut());
        }
        tir::ExprKind::IfSome {
            origin: _,
            bind: _,
            scrutinee,
            then_block,
            else_block,
            cover,
        } => {
            walk_expr(map, scrutinee);
            if let Some(cover) = cover {
                number_branch(map, cover);
            }
            walk_if_blocks(map, then_block, else_block.as_deref_mut());
        }
        tir::ExprKind::Is {
            scrutinee,
            pattern: _,
        } => walk_expr(map, scrutinee),
        tir::ExprKind::Match {
            scrutinee,
            temp: _,
            arms,
            cover,
            cover_header,
        } => {
            walk_expr(map, scrutinee);
            if let Some(cover) = cover {
                number_branch(map, cover);
                for arm in arms {
                    walk_block(map, &mut arm.body);
                }
            } else {
                let header = *cover_header;
                for arm in arms {
                    if let Some(guard) = &mut arm.guard {
                        walk_expr(map, guard);
                        if let Some(guard_if) = arm.cover_guard_if {
                            arm.cover_guard_false = Some(push_point(
                                map,
                                CoverageKind::MatchGuardFalse,
                                guard_if,
                                Some(guard.span),
                                header,
                            ));
                        }
                    }
                    arm.cover_arm = Some(push_point(
                        map,
                        CoverageKind::MatchArm,
                        arm.pattern.span,
                        arm.cover_span,
                        header,
                    ));
                    walk_block(map, &mut arm.body);
                }
            }
        }
        tir::ExprKind::Slice {
            base,
            start,
            end,
            inclusive: _,
            safe: _,
            span: _,
        } => {
            walk_expr(map, base);
            for bound in start.iter_mut().chain(end) {
                walk_expr(map, bound);
            }
        }
        tir::ExprKind::Loop {
            body,
            crossed: _,
            stashed: _,
            cover,
        } => {
            if let Some(cover) = cover {
                walk_loop_header(map, cover, body);
            } else {
                walk_block(map, body);
            }
        }
        tir::ExprKind::Block(block) => walk_block(map, block),
        tir::ExprKind::MutCall {
            call,
            muts,
            apart,
            back,
            safe,
        } => {
            if let Some(safe) = safe {
                let tir::SafeReceiver {
                    place,
                    lets,
                    plain: _,
                    cover,
                } = &mut **safe;
                walk_place(map, place);
                for entry in cover {
                    number_branch(map, entry);
                }
                walk_block(map, lets);
            }
            for m in muts {
                for stmt in &mut m.setup {
                    walk_stmt(map, stmt);
                }
                walk_expr(map, &mut m.read);
            }
            for test in apart {
                for (lhs, rhs) in &mut test.pairs {
                    walk_expr(map, lhs);
                    walk_expr(map, rhs);
                }
            }
            walk_expr(map, call);
            walk_block(map, back);
        }
    }
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use super::*;
    use crate::front_end::{PRELUDE_SOURCE, checked_timed_with_mode};
    use crate::source::line_col;
    use crate::timings::Timings;

    fn numbered(src: &str) -> (Program, CoverageMap) {
        crate::on_compiler_stack(|| {
            let (program, diagnostics) = checked_timed_with_mode(
                PRELUDE_SOURCE,
                src,
                &mut Timings::off(),
                tir::CompileMode::Verify,
            );
            let errors: Vec<_> = diagnostics
                .iter()
                .filter(|d| d.severity() == crate::diagnostic::Severity::Error)
                .collect();
            assert!(
                errors.is_empty(),
                "expected error-free program, got errors:\n{errors:?}\nsrc:\n{src}"
            );
            let mut program = program.expect("program should check");
            let map = number_program(&mut program);
            (program, map)
        })
    }

    fn pos(src: &str, span: Span) -> String {
        let (line, col) = line_col(src, span.start());
        format!("{line}:{col}")
    }

    fn slice(src: &str, span: Span) -> &str {
        &src[span.range()]
    }

    fn find_kind(map: &CoverageMap, kind: CoverageKind) -> &CoveragePoint {
        map.points
            .iter()
            .find(|p| p.kind == kind)
            .unwrap_or_else(|| {
                let got: Vec<&str> = map.points.iter().map(|p| p.kind.as_str()).collect();
                panic!("missing coverage kind `{}` in {got:?}", kind.as_str());
            })
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "verifies all 17 coverage kinds, spans, and headers in one table"
    )]
    fn coverage_numbering_should_record_all_kinds_spans_and_headers() {
        let src = "fn f(x: i64) -> i64 { x + 1 }";
        let (_, map) = numbered(src);
        assert_eq!(map.points.len(), 1);
        let entry = &map.points[0];
        assert_eq!(entry.kind, CoverageKind::FnEntry);
        assert_eq!(pos(src, entry.span), "1:4");
        assert_eq!(
            slice(src, entry.header_span.unwrap()),
            "fn f(x: i64) -> i64"
        );
        assert_eq!(slice(src, entry.body_span.unwrap()), "{ x + 1 }");

        let src = "struct S {\n  x: i64\n  fn get(self) -> i64 { self.x }\n}";
        let (_, map) = numbered(src);
        let entry = find_kind(&map, CoverageKind::FnEntry);
        assert_eq!(pos(src, entry.span), "3:6");

        let src = "fn f(b: bool) -> i64 { if b { 1 } else { 2 } }";
        let (_, map) = numbered(src);
        let then_pt = find_kind(&map, CoverageKind::IfThen);
        let else_pt = find_kind(&map, CoverageKind::IfElse);
        assert_eq!(pos(src, then_pt.span), "1:24");
        assert_eq!(slice(src, then_pt.body_span.unwrap()), "{ 1 }");
        assert_eq!(slice(src, then_pt.header_span.unwrap()), "if b");
        assert_eq!(pos(src, else_pt.span), "1:35");
        assert_eq!(slice(src, else_pt.body_span.unwrap()), "{ 2 }");
        assert_eq!(slice(src, else_pt.header_span.unwrap()), "if b");

        let src = "fn f(b: bool) -> i64 { if b { return 1 }; 2 }";
        let (_, map) = numbered(src);
        let else_pt = find_kind(&map, CoverageKind::IfElse);
        assert_eq!(pos(src, else_pt.span), "1:24");
        assert_eq!(else_pt.body_span, None);
        assert_eq!(slice(src, else_pt.header_span.unwrap()), "if b");

        let src = "fn f(o: i64?) -> i64 { if let x = o { x } else { 0 } }";
        let (_, map) = numbered(src);
        let else_pt = find_kind(&map, CoverageKind::IfElse);
        assert_eq!(pos(src, else_pt.span), "1:43");
        assert_eq!(slice(src, else_pt.header_span.unwrap()), "if let x = o");

        let src = "enum E { A(i64); B }\nfn f(e: E) -> i64 { if let A(x) = e { x } else { 0 } }";
        let (_, map) = numbered(src);
        let then_pt = find_kind(&map, CoverageKind::IfThen);
        let else_pt = find_kind(&map, CoverageKind::IfElse);
        assert_eq!(pos(src, then_pt.span), "2:21");
        assert_eq!(pos(src, else_pt.span), "2:43");

        let src = "fn f(a: bool, b: bool) -> i64 { if a { 1 } else if b { 2 } else { 3 } }";
        let (_, map) = numbered(src);
        let if_thens: Vec<_> = map
            .points
            .iter()
            .filter(|p| p.kind == CoverageKind::IfThen)
            .collect();
        let if_elses: Vec<_> = map
            .points
            .iter()
            .filter(|p| p.kind == CoverageKind::IfElse)
            .collect();
        assert_eq!(if_thens.len(), 2);
        assert_eq!(if_elses.len(), 2);
        assert_eq!(pos(src, if_elses[0].span), "1:44");
        assert_eq!(pos(src, if_thens[1].span), "1:49");
        assert_eq!(pos(src, if_elses[1].span), "1:60");

        let src = "fn f(o: i64?) -> i64 { let x = o else { return 0 }; x }";
        let (_, map) = numbered(src);
        let m = find_kind(&map, CoverageKind::LetElseMatch);
        let d = find_kind(&map, CoverageKind::LetElseDiverge);
        assert_eq!(pos(src, m.span), "1:24");
        assert_eq!(pos(src, d.span), "1:34");
        assert_eq!(slice(src, m.header_span.unwrap()), "let x = o");
        assert_eq!(slice(src, d.body_span.unwrap()), "{ return 0 }");

        let src = "fn f(x: i64) -> i64 { match x { 1 | 2 => 10; _ => 20 } }";
        let (_, map) = numbered(src);
        let arms: Vec<_> = map
            .points
            .iter()
            .filter(|p| p.kind == CoverageKind::MatchArm)
            .collect();
        assert_eq!(arms.len(), 2);
        assert_eq!(pos(src, arms[0].span), "1:33");
        assert_eq!(pos(src, arms[1].span), "1:46");
        assert_eq!(slice(src, arms[0].header_span.unwrap()), "match x");

        let src = "fn f(x: i64) -> i64 { match x { n if n > 0 => n; _ => 0 } }";
        let (_, map) = numbered(src);
        let gf = find_kind(&map, CoverageKind::MatchGuardFalse);
        assert_eq!(pos(src, gf.span), "1:35");
        assert_eq!(slice(src, gf.body_span.unwrap()), "n > 0");

        let src = "fn f(n: i64) -> i64 { let mut i = 0; while i < n { i += 1 }; i }";
        let (_, map) = numbered(src);
        let lb = find_kind(&map, CoverageKind::LoopBody);
        let le = find_kind(&map, CoverageKind::LoopExit);
        assert_eq!(pos(src, lb.span), "1:38");
        assert_eq!(pos(src, le.span), "1:38");
        assert_eq!(slice(src, lb.header_span.unwrap()), "while i < n");
        assert_eq!(slice(src, lb.body_span.unwrap()), "{ i += 1 }");

        let src = "enum E { A(i64); B }\nfn f(e: E) -> i64 { let mut cur = e; let mut s = 0; while let A(x) = cur { s += x; cur = E.B }; s }";
        let (_, map) = numbered(src);
        let lb = find_kind(&map, CoverageKind::LoopBody);
        assert_eq!(pos(src, lb.span), "2:53");

        let src = "fn f() -> i64 { let mut s = 0; for i in 0..=3 { s += i }; s }";
        let (_, map) = numbered(src);
        assert_eq!(
            map.points
                .iter()
                .filter(|p| matches!(p.kind, CoverageKind::IfThen | CoverageKind::IfElse))
                .count(),
            0,
            "for ..= must emit zero synthetic if points"
        );
        let lb = find_kind(&map, CoverageKind::LoopBody);
        assert_eq!(pos(src, lb.span), "1:32");

        let src = "fn f(a: bool, b: bool) -> bool { a && b }";
        let (_, map) = numbered(src);
        assert_eq!(
            pos(src, find_kind(&map, CoverageKind::LogicalShortCircuit).span),
            "1:36"
        );
        assert_eq!(
            pos(src, find_kind(&map, CoverageKind::LogicalRhs).span),
            "1:36"
        );

        let src = "fn f(a: bool, b: bool) -> bool { a || b }";
        let (_, map) = numbered(src);
        assert_eq!(
            pos(src, find_kind(&map, CoverageKind::LogicalRhs).span),
            "1:36"
        );

        let src = "fn f(o: i64?) -> i64 { o ?? 0 }";
        let (_, map) = numbered(src);
        assert_eq!(
            pos(src, find_kind(&map, CoverageKind::CoalesceFallback).span),
            "1:26"
        );
        assert_eq!(
            slice(
                src,
                find_kind(&map, CoverageKind::CoalesceSome)
                    .body_span
                    .unwrap()
            ),
            "o"
        );

        let src = "struct Box { n: i64 }\nfn f(c: Box?) -> i64? { c?.n }";
        let (_, map) = numbered(src);
        assert_eq!(
            pos(src, find_kind(&map, CoverageKind::OptionalChainNone).span),
            "2:26"
        );
        assert_eq!(
            slice(
                src,
                find_kind(&map, CoverageKind::OptionalChainSome)
                    .body_span
                    .unwrap()
            ),
            "n"
        );

        let src = "struct Box { n: i64 }\nfn f(mut c: Box?) { c?.n = 2 }";
        let (_, map) = numbered(src);
        assert_eq!(
            pos(src, find_kind(&map, CoverageKind::OptionalChainNone).span),
            "2:22"
        );
        assert_eq!(
            slice(
                src,
                find_kind(&map, CoverageKind::OptionalChainSome)
                    .body_span
                    .unwrap()
            ),
            "n = 2"
        );

        let src = "fn f(a: i64, b: i64, c: i64) -> bool { a < b < c }";
        let (_, map) = numbered(src);
        let cc = find_kind(&map, CoverageKind::CompareChainContinue);
        let sc = find_kind(&map, CoverageKind::CompareChainShortCircuit);
        assert_eq!(pos(src, cc.span), "1:42");
        assert_eq!(pos(src, sc.span), "1:42");
        assert_eq!(slice(src, cc.header_span.unwrap()), "a < b");

        let src = "fn f(a: string, b: string, c: string) -> bool { a < b < c }";
        let (_, map) = numbered(src);
        assert_eq!(
            pos(
                src,
                find_kind(&map, CoverageKind::CompareChainShortCircuit).span
            ),
            "1:51"
        );

        let src = "fn chk<T: Ord>(a: T, b: T, c: T) -> bool { a < b < c }\n@test\nfn t() { assert(chk<string>(\"a\", \"b\", \"c\")) }";
        let (_, map) = numbered(src);
        assert_eq!(
            pos(
                src,
                find_kind(&map, CoverageKind::CompareChainShortCircuit).span
            ),
            "1:46"
        );

        // Verify all 17 CoverageKind::as_str strings match the spec table.
        let kind_names = [
            (CoverageKind::FnEntry, "fn_entry"),
            (CoverageKind::IfThen, "if_then"),
            (CoverageKind::IfElse, "if_else"),
            (CoverageKind::LetElseMatch, "let_else_match"),
            (CoverageKind::LetElseDiverge, "let_else_diverge"),
            (CoverageKind::MatchArm, "match_arm"),
            (CoverageKind::MatchGuardFalse, "match_guard_false"),
            (CoverageKind::LoopBody, "loop_body"),
            (CoverageKind::LoopExit, "loop_exit"),
            (CoverageKind::LogicalRhs, "logical_rhs"),
            (CoverageKind::LogicalShortCircuit, "logical_short_circuit"),
            (CoverageKind::CoalesceSome, "coalesce_some"),
            (CoverageKind::CoalesceFallback, "coalesce_fallback"),
            (CoverageKind::OptionalChainSome, "optional_chain_some"),
            (CoverageKind::OptionalChainNone, "optional_chain_none"),
            (CoverageKind::CompareChainContinue, "compare_chain_continue"),
            (
                CoverageKind::CompareChainShortCircuit,
                "compare_chain_short_circuit",
            ),
        ];
        for (kind, want) in kind_names {
            assert_eq!(kind.as_str(), want);
        }

        // Verify unique sequential IDs 0..K.
        for (idx, pt) in map.points.iter().enumerate() {
            assert_eq!(pt.id, u32::try_from(idx).unwrap());
        }
    }

    #[test]
    fn coverage_numbering_should_exclude_main_tests_prelude_and_assert_subtrees() {
        let src = "\
struct P: Display, Eq { x: i64 }
fn main() {
    let p = P(x: 1)
    if p == P(x: 1) { print(p) }
}
@test
fn t() {
    let o: string? = None
    assert(true && true, o ?? \"x\")
}
";
        let (_, map) = numbered(src);
        assert!(
            map.points.is_empty(),
            "expected zero points for main, @test, prelude, generated conformances, and assert subtrees; got: {map:?}"
        );

        let with_assert = "\
fn helper(a: bool, b: bool, o: string?) {
    assert(a && b, o ?? \"x\")
}
";
        let (_, map) = numbered(with_assert);
        assert_eq!(
            map.points.len(),
            1,
            "expected only fn_entry for helper, zero points inside assert subtrees: {map:?}"
        );
        assert_eq!(map.points[0].kind, CoverageKind::FnEntry);
    }

    #[test]
    fn coverage_numbering_should_walk_is_scrutinee() {
        let src = "fn check(a: bool, b: bool) -> bool { (a && b) is true }";
        let (_, map) = numbered(src);
        assert!(
            map.points
                .iter()
                .any(|p| p.kind == CoverageKind::LogicalRhs),
            "expected logical point inside `is` scrutinee, got: {map:?}"
        );
    }

    #[test]
    fn coverage_numbering_should_keep_uninstantiated_generics_and_share_slots() {
        fn find_and_cover(expr: &tir::Expr) -> Option<(Option<u32>, Option<u32>)> {
            match &expr.kind {
                tir::ExprKind::Binary {
                    op: tir::BinaryOp::And,
                    cover: Some(cover),
                    ..
                } => Some((cover.then_id, cover.else_id)),
                tir::ExprKind::Block(block) => block.value.as_deref().and_then(find_and_cover),
                _ => None,
            }
        }
        let src = "\
fn unused_gen<T>(x: T) -> T { x }
fn chk<T: Ord>(a: T, b: T, c: T) -> bool { a < b < c }
@test
fn t() {
    assert(chk<string>(\"a\", \"b\", \"c\"))
    assert(!chk<i64>(3, 2, 1))
}
";
        let (program, map) = numbered(src);
        let unused_entries: Vec<_> = map
            .points
            .iter()
            .filter(|p| p.kind == CoverageKind::FnEntry && pos(src, p.span) == "1:4")
            .collect();
        assert_eq!(unused_entries.len(), 1);

        let chain_sc = find_kind(&map, CoverageKind::CompareChainShortCircuit);
        let chain_cont = find_kind(&map, CoverageKind::CompareChainContinue);

        let mono = crate::on_compiler_stack(|| {
            crate::mono::instantiate_with_mode(program, tir::CompileMode::Verify)
                .expect("mono should succeed")
        });
        let chk_str = mono
            .functions
            .iter()
            .find(|f| f.name == "chk<string>")
            .expect("chk<string> should be instantiated");
        let mut found_cover = None;
        if let Some(val) = &chk_str.body.value {
            found_cover = find_and_cover(val);
        }
        assert_eq!(
            found_cover,
            Some((Some(chain_cont.id), Some(chain_sc.id))),
            "Mono::compare should preserve BranchCover IDs onto lowered Binary(And)"
        );
    }

    #[test]
    fn mir_lowering_should_emit_cover_only_in_verify_mode() {
        let src = "\
fn helper(b: bool) -> i64 {
    if b { 1 } else { 2 }
}
@test
fn t() {
    assert(helper(true) == 1)
}
";
        let count_covers = |mode: tir::CompileMode| {
            crate::on_compiler_stack(|| {
                let (program, _cov, diagnostics) = crate::front_end::front_end_with_coverage(
                    PRELUDE_SOURCE,
                    src,
                    &mut Timings::off(),
                    mode,
                );
                assert!(
                    diagnostics
                        .iter()
                        .all(|d| d.severity() != crate::diagnostic::Severity::Error),
                    "unexpected errors: {diagnostics:?}"
                );
                let program = program.expect("program should compile");
                let mir = crate::mir::build_for_mode(&program, mode);
                mir.functions
                    .iter()
                    .flat_map(|f| &f.blocks)
                    .flat_map(|b| &b.stmts)
                    .filter(|s| matches!(s, crate::mir::Statement::Cover(_)))
                    .count()
            })
        };
        assert_eq!(count_covers(tir::CompileMode::Test), 0);
        assert!(count_covers(tir::CompileMode::Verify) >= 3);

        let prog_src = "fn helper(b: bool) -> i64 { if b { 1 } else { 2 } }\nfn main() { print(helper(true)) }";
        let prog_covers = crate::on_compiler_stack(|| {
            let (program, cov, diagnostics) = crate::front_end::front_end_with_coverage(
                PRELUDE_SOURCE,
                prog_src,
                &mut Timings::off(),
                tir::CompileMode::Program,
            );
            assert!(cov.is_none());
            assert!(
                diagnostics
                    .iter()
                    .all(|d| d.severity() != crate::diagnostic::Severity::Error)
            );
            let program = program.expect("program should compile");
            let mir = crate::mir::build_for_mode(&program, tir::CompileMode::Program);
            mir.functions
                .iter()
                .flat_map(|f| &f.blocks)
                .flat_map(|b| &b.stmts)
                .filter(|s| matches!(s, crate::mir::Statement::Cover(_)))
                .count()
        });
        assert_eq!(prog_covers, 0);
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "builds, links, and executes a split-unit Verify binary end to end"
    )]
    fn split_unit_verify_binary_should_record_coverage_hits_across_units() {
        let src = "\
fn helper(b: bool) -> i64 {
    if b { 1 } else { 2 }
}
fn other(x: i64) -> i64 {
    x + 1
}
@test
fn t_one() {
    assert(helper(true) == 1)
}
@test
fn t_two() {
    assert(other(4) == 5)
}
";
        let (cov_map, r0, r1) = crate::on_compiler_stack(|| {
            let (program, cov_map, diagnostics) = crate::front_end::front_end_with_coverage(
                PRELUDE_SOURCE,
                src,
                &mut Timings::off(),
                tir::CompileMode::Verify,
            );
            assert!(
                diagnostics
                    .iter()
                    .all(|d| d.severity() != crate::diagnostic::Severity::Error),
                "unexpected errors: {diagnostics:?}"
            );
            let program = program.expect("program should compile");
            let cov_map = cov_map.expect("verify mode should produce coverage map");
            let mir = crate::mir::build_for_mode(&program, tir::CompileMode::Verify);
            let units =
                crate::codegen::units::split(&mir, &program, Some(2), crate::codegen::OptLevel::O0);
            assert_eq!(units.len(), 2, "expected 2 split codegen units");
            crate::codegen::initialize_native_target().expect("native target should init");
            let machine = crate::codegen::create_target_machine(crate::codegen::OptLevel::O0)
                .expect("target machine should build");
            let analyses = crate::codegen::Analyses::new(&program, &mir, src);
            let dir = std::env::temp_dir().join(format!(
                "sisu-cov-split-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir_all(&dir).expect("temp dir should be created");
            let dir_guard = crate::test_runner::TempDirGuard(dir);
            let dir = &dir_guard.0;
            let mut objects = Vec::new();
            for unit in &units {
                let context = inkwell::context::Context::create();
                let module = crate::codegen::compile_unit(
                    &context,
                    &program,
                    &mir,
                    &analyses,
                    unit,
                    "cov.sisu",
                    src,
                    &machine,
                    crate::codegen::OptLevel::O0,
                    true,
                    tir::CompileMode::Verify,
                    cov_map.points.len(),
                );
                module.verify().unwrap_or_else(|e| {
                    panic!(
                        "unit {} IR invalid: {e}\n{}",
                        unit.index,
                        module.print_to_string()
                    )
                });
                let obj = dir.join(format!("u{}.o", unit.index));
                machine
                    .write_to_file(&module, inkwell::targets::FileType::Object, &obj)
                    .expect("object should write");
                objects.push(obj);
            }
            let exe = dir.join("test_bin");
            let runtime = crate::link::test_runtime(crate::Allocator::Mimalloc);
            crate::link::link(
                &objects,
                &crate::link::Linking {
                    runtime: &runtime,
                    output: &exe,
                    linker: None,
                    sanitize: None,
                },
            )
            .expect("binary should link");
            let run_idx = |idx: &str| {
                let report = dir.join(format!("report-{idx}.bin"));
                let status = Command::new(&exe)
                    .args(["--sisu-test-index", idx, "--sisu-report-file"])
                    .arg(&report)
                    .status()
                    .expect("test binary should run");
                assert!(status.success(), "test binary {idx} exited {status}");
                std::fs::read(&report).expect("report file should exist")
            };
            let r0 = run_idx("0");
            let r1 = run_idx("1");
            (cov_map, r0, r1)
        });
        let parse_cov = |bytes: &[u8]| {
            assert_eq!(&bytes[..4], b"SSRT");
            let assert_count = u64::from_le_bytes(bytes[4..12].try_into().unwrap());
            let panic_len =
                usize::try_from(u64::from_le_bytes(bytes[12..20].try_into().unwrap())).unwrap();
            let cov_len =
                usize::try_from(u64::from_le_bytes(bytes[20..28].try_into().unwrap())).unwrap();
            assert_eq!(assert_count, 1);
            assert_eq!(panic_len, 0);
            assert_eq!(cov_len, cov_map.points.len());
            bytes[28 + panic_len..28 + panic_len + cov_len].to_vec()
        };
        let c0 = parse_cov(&r0);
        let c1 = parse_cov(&r1);
        let merged: Vec<u8> = c0.iter().zip(&c1).map(|(a, b)| a | b).collect();
        let hit_by_kind: Vec<_> = cov_map
            .points
            .iter()
            .map(|pt| (pt.kind, pos(src, pt.span), merged[pt.id as usize]))
            .collect();
        // `helper` entry (1:4), `if_then` (2:5), and `other` entry (4:4) hit;
        // `helper` `if_else` (2:16) missed.
        assert_eq!(
            hit_by_kind,
            vec![
                (CoverageKind::FnEntry, "1:4".to_owned(), 1),
                (CoverageKind::IfThen, "2:5".to_owned(), 1),
                (CoverageKind::IfElse, "2:16".to_owned(), 0),
                (CoverageKind::FnEntry, "4:4".to_owned(), 1),
            ]
        );
    }

    #[test]
    fn verify_lowering_should_handle_implicit_else_variants_without_panicking() {
        let src = "\
enum E { A(i64); B }
fn ret_if(b: bool) -> i64 {
    if b { return 1 }
    2
}
fn fall_if(b: bool) -> i64 {
    let mut x = 1
    if b { x = 2 }
    x
}
fn ret_if_let_i64(o: i64?) -> i64 {
    if let x = o { return x }
    0
}
fn ret_if_let_str(o: string?) -> i64 {
    if let s = o { return s.len() }
    0
}
fn ret_if_let_enum(e: E) -> i64 {
    if let A(x) = e { return x }
    0
}
fn else_if_no_final(a: bool, b: bool) -> i64 {
    if a { return 1 } else if b { return 2 }
    3
}
@test
fn t() {
    assert(ret_if(true) == 1)
    assert(fall_if(false) == 1)
    assert(ret_if_let_i64(Some(5)) == 5)
    assert(ret_if_let_str(Some(\"hi\")) == 2)
    assert(ret_if_let_enum(E.A(3)) == 3)
    assert(else_if_no_final(false, true) == 2)
}
";
        let (_, cov_map) = numbered(src);
        let cov_bytes = run_verify_single_unit(src);
        let hit_by_kind: Vec<_> = cov_map
            .points
            .iter()
            .map(|pt| (pt.kind, pos(src, pt.span), cov_bytes[pt.id as usize]))
            .collect();
        assert!(
            hit_by_kind
                .iter()
                .any(|(k, _, h)| *k == CoverageKind::IfElse && *h == 1),
            "expected at least one implicit if_else hit: {hit_by_kind:?}"
        );
        assert!(
            hit_by_kind
                .iter()
                .any(|(k, _, h)| *k == CoverageKind::IfThen && *h == 1),
            "expected at least one if_then hit: {hit_by_kind:?}"
        );
    }

    fn run_verify_single_unit(src: &str) -> Vec<u8> {
        crate::on_compiler_stack(|| {
            let (program, cov_map, diagnostics) = crate::front_end::front_end_with_coverage(
                PRELUDE_SOURCE,
                src,
                &mut Timings::off(),
                tir::CompileMode::Verify,
            );
            assert!(
                diagnostics
                    .iter()
                    .all(|d| d.severity() != crate::diagnostic::Severity::Error),
                "unexpected errors: {diagnostics:?}"
            );
            let program = program.expect("program should compile");
            let cov_map = cov_map.expect("verify mode should produce coverage map");
            let mir = crate::mir::build_for_mode(&program, tir::CompileMode::Verify);
            let units =
                crate::codegen::units::split(&mir, &program, Some(1), crate::codegen::OptLevel::O0);
            crate::codegen::initialize_native_target().expect("native target should init");
            let machine = crate::codegen::create_target_machine(crate::codegen::OptLevel::O0)
                .expect("target machine should build");
            let analyses = crate::codegen::Analyses::new(&program, &mir, src);
            let dir = std::env::temp_dir().join(format!(
                "sisu-cov-run-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir_all(&dir).expect("temp dir should be created");
            let dir_guard = crate::test_runner::TempDirGuard(dir);
            let dir = &dir_guard.0;
            let context = inkwell::context::Context::create();
            let module = crate::codegen::compile_unit(
                &context,
                &program,
                &mir,
                &analyses,
                &units[0],
                "cov.sisu",
                src,
                &machine,
                crate::codegen::OptLevel::O0,
                true,
                tir::CompileMode::Verify,
                cov_map.points.len(),
            );
            module.verify().unwrap_or_else(|e| {
                panic!("IR invalid: {e}\n{}", module.print_to_string());
            });
            let obj = dir.join("u0.o");
            machine
                .write_to_file(&module, inkwell::targets::FileType::Object, &obj)
                .expect("object should write");
            let exe = dir.join("test_bin");
            let runtime = crate::link::test_runtime(crate::Allocator::Mimalloc);
            crate::link::link(
                &[obj],
                &crate::link::Linking {
                    runtime: &runtime,
                    output: &exe,
                    linker: None,
                    sanitize: None,
                },
            )
            .expect("binary should link");
            let report = dir.join("report.bin");
            let status = Command::new(&exe)
                .args(["--sisu-test-index", "0", "--sisu-report-file"])
                .arg(&report)
                .status()
                .expect("test binary should run");
            assert!(status.success(), "test binary exited {status}");
            let bytes = std::fs::read(&report).expect("report file should exist");
            assert_eq!(&bytes[..4], b"SSRT");
            let panic_len =
                usize::try_from(u64::from_le_bytes(bytes[12..20].try_into().unwrap())).unwrap();
            let cov_len =
                usize::try_from(u64::from_le_bytes(bytes[20..28].try_into().unwrap())).unwrap();
            assert_eq!(panic_len, 0);
            assert_eq!(cov_len, cov_map.points.len());
            bytes[28 + panic_len..28 + panic_len + cov_len].to_vec()
        })
    }

    #[test]
    fn optional_push_verify_binary_should_record_some_and_none_hits() {
        let src = "\
struct C { xs: [i64]? }
fn push_local(init: [i64]?, v: i64) -> i64 {
    let mut xs = init
    xs?.push(v)
    if let arr = xs { arr.len() } else { -1 }
}
fn push_chain(init: C?, v: i64) -> i64 {
    let mut c = init
    c?.xs?.push(v)
    if let obj = c {
        if let arr = obj.xs { arr.len() } else { -2 }
    } else {
        -1
    }
}
@test
fn t() {
    assert(push_local(Some([1]), 2) == 2)
    assert(push_local(None, 2) == -1)
    assert(push_chain(Some(C(xs: Some([1]))), 2) == 2)
    assert(push_chain(Some(C(xs: None)), 2) == -2)
    assert(push_chain(None, 2) == -1)
}
";
        let (_, map) = numbered(src);
        let cov_bytes = run_verify_single_unit(src);
        let chain_present: Vec<_> = map
            .points
            .iter()
            .filter(|p| p.kind == CoverageKind::OptionalChainSome)
            .collect();
        let chain_absent: Vec<_> = map
            .points
            .iter()
            .filter(|p| p.kind == CoverageKind::OptionalChainNone)
            .collect();
        assert_eq!(chain_present.len(), 3);
        assert_eq!(chain_absent.len(), 3);
        for pt in chain_present.into_iter().chain(chain_absent) {
            assert_eq!(
                cov_bytes[pt.id as usize],
                1,
                "expected {:?} at {} to be hit",
                pt.kind,
                pos(src, pt.span)
            );
        }
    }

    #[test]
    fn coverage_numbering_should_record_optional_push_and_full_chain_body_span() {
        let src = "fn f(mut xs: [i64]?) { xs?.push(1) }";
        let (_, map) = numbered(src);
        let present_pts: Vec<_> = map
            .points
            .iter()
            .filter(|p| p.kind == CoverageKind::OptionalChainSome)
            .collect();
        let absent_pts: Vec<_> = map
            .points
            .iter()
            .filter(|p| p.kind == CoverageKind::OptionalChainNone)
            .collect();
        assert_eq!(
            present_pts.len(),
            1,
            "xs?.push(1) should emit optional_chain_some"
        );
        assert_eq!(
            absent_pts.len(),
            1,
            "xs?.push(1) should emit optional_chain_none"
        );
        assert_eq!(pos(src, absent_pts[0].span), "1:26");
        assert_eq!(slice(src, present_pts[0].body_span.unwrap()), "push(1)");

        let src = "struct C { xs: [i64]? }\nfn f(mut c: C?) {\n  c?.xs?.push(\n    1\n  )\n}";
        let (_, map) = numbered(src);
        let present_pts: Vec<_> = map
            .points
            .iter()
            .filter(|p| p.kind == CoverageKind::OptionalChainSome)
            .collect();
        let absent_pts: Vec<_> = map
            .points
            .iter()
            .filter(|p| p.kind == CoverageKind::OptionalChainNone)
            .collect();
        assert_eq!(
            present_pts.len(),
            2,
            "c?.xs?.push should emit two optional_chain_some points"
        );
        assert_eq!(
            absent_pts.len(),
            2,
            "c?.xs?.push should emit two optional_chain_none points"
        );
        let outer_some = present_pts
            .iter()
            .find(|p| pos(src, p.span) == "3:4")
            .expect("outer ?. should be at 3:4");
        assert_eq!(
            slice(src, outer_some.body_span.unwrap()),
            "xs?.push(\n    1\n  )"
        );
        let inner_some = present_pts
            .iter()
            .find(|p| pos(src, p.span) == "3:8")
            .expect("inner ?. should be at 3:8");
        assert_eq!(
            slice(src, inner_some.body_span.unwrap()),
            "push(\n    1\n  )"
        );
    }

    fn temp_dir(prefix: &str) -> crate::test_runner::TempDirGuard {
        let dir = std::env::temp_dir().join(format!(
            "sisu-cov-{prefix}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir should be created");
        crate::test_runner::TempDirGuard(dir)
    }

    fn run_git(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "Sisu Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
            .env("GIT_COMMITTER_NAME", "Sisu Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
            .output()
            .expect("git command should spawn");
        assert!(
            out.status.success(),
            "git {args:?} failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn init_repo(dir: &Path) {
        run_git(dir, &["init"]);
        run_git(dir, &["config", "commit.gpgsign", "false"]);
    }

    fn write_and_commit(dir: &Path, name: &str, content: &str, msg: &str) {
        std::fs::write(dir.join(name), content).expect("source file should write");
        run_git(dir, &["--literal-pathspecs", "add", name]);
        run_git(dir, &["commit", "-m", msg]);
    }

    #[test]
    fn git_scope_should_handle_all_repo_states_and_custom_config() {
        // Explicit --all-coverage and inline (-e) always resolve to File with since: None.
        let inline = resolve_git_scope(None, None, false).expect("inline scope should succeed");
        assert_eq!(inline.scope, CoverageScope::File);
        assert_eq!(inline.since, None);

        let all = resolve_git_scope(None, None, true).expect("all-coverage scope should succeed");
        assert_eq!(all.scope, CoverageScope::File);
        assert_eq!(all.since, None);

        // Non-git directory: default falls back to File; explicit --since errors.
        let non_git = temp_dir("non-git");
        let non_git_file = non_git.0.join("a.sisu");
        std::fs::write(&non_git_file, "fn f() -> i64 { 1 }\n").unwrap();
        let res = resolve_git_scope(Some(&non_git_file), None, false)
            .expect("non-git default should fall back to File");
        assert_eq!(res.scope, CoverageScope::File);
        assert_eq!(res.since, None);
        assert!(
            resolve_git_scope(Some(&non_git_file), Some("HEAD"), false).is_err(),
            "explicit --since outside git repo should error"
        );

        // Zero-commit repo: default falls back to File; explicit --since errors.
        let empty_repo = temp_dir("empty-repo");
        init_repo(&empty_repo.0);
        let empty_file = empty_repo.0.join("a.sisu");
        std::fs::write(&empty_file, "fn f() -> i64 { 1 }\n").unwrap();
        let res = resolve_git_scope(Some(&empty_file), None, false)
            .expect("zero-commit default should fall back to File");
        assert_eq!(res.scope, CoverageScope::File);
        assert_eq!(res.since, None);
        assert!(
            resolve_git_scope(Some(&empty_file), Some("HEAD"), false).is_err(),
            "explicit --since in zero-commit repo should error"
        );

        // Repo with a commit: untracked, clean, bad ref, option-like ref, and custom config.
        let repo = temp_dir("states");
        init_repo(&repo.0);
        let tracked = repo.0.join("tracked.sisu");
        write_and_commit(&repo.0, "tracked.sisu", "fn f() -> i64 { 1 }\n", "initial");

        // Untracked file falls back to File with since: None even with explicit --since HEAD.
        let untracked = repo.0.join("new.sisu");
        std::fs::write(&untracked, "fn g() -> i64 { 2 }\n").unwrap();
        for explicit in [None, Some("HEAD")] {
            let res = resolve_git_scope(Some(&untracked), explicit, false)
                .expect("untracked file should resolve to File");
            assert_eq!(res.scope, CoverageScope::File);
            assert_eq!(res.since, None);
        }

        // Clean committed file falls back to File with since: None.
        for explicit in [None, Some("HEAD")] {
            let res = resolve_git_scope(Some(&tracked), explicit, false)
                .expect("clean file should resolve to File");
            assert_eq!(res.scope, CoverageScope::File);
            assert_eq!(res.since, None);
        }

        // Bad revision and option-like revision fail.
        assert!(
            resolve_git_scope(Some(&tracked), Some("nonexistent_ref"), false).is_err(),
            "unknown revision should error"
        );
        assert!(
            resolve_git_scope(Some(&tracked), Some("--no-index"), false).is_err(),
            "option-like revision should error"
        );

        // Dirty file with external diff, forced color, and diff options in the command env.
        run_git(&repo.0, &["config", "diff.external", "/bin/true"]);
        run_git(&repo.0, &["config", "color.ui", "always"]);
        let dirty_src = "fn f() -> i64 { 42 }\n";
        std::fs::write(&tracked, dirty_src).unwrap();
        let diff_cmd = git_diff_command(&repo.0, "HEAD", Path::new("tracked.sisu"));
        assert!(
            diff_cmd
                .get_envs()
                .any(|(k, v)| k == "GIT_DIFF_OPTS" && v.is_none()),
            "git diff command should remove GIT_DIFF_OPTS"
        );
        let res = resolve_git_scope(Some(&tracked), None, false)
            .expect("dirty file should ignore diff.external and color.ui");
        assert_eq!(res.scope, CoverageScope::Diff("HEAD".to_owned()));
        assert_eq!(res.since.as_deref(), Some("HEAD"));
        let (_, dirty_map) = numbered(dirty_src);
        let dirty_report = evaluate_coverage(
            &dirty_map,
            &[0],
            &res,
            dirty_src,
            &LineIndex::new(dirty_src),
            100.0,
        );
        assert_eq!(dirty_report.required, 1, "dirty file should match line 1");
        assert_eq!(dirty_report.misses[0].kind, CoverageKind::FnEntry);

        // Second commit lets --since HEAD~1 see the change while default HEAD falls back to File.
        run_git(&repo.0, &["add", "tracked.sisu"]);
        run_git(&repo.0, &["commit", "-m", "second"]);
        let res_prev = resolve_git_scope(Some(&tracked), Some("HEAD~1"), false)
            .expect("dirty relative to HEAD~1 should succeed");
        assert_eq!(res_prev.scope, CoverageScope::Diff("HEAD~1".to_owned()));
        assert_eq!(res_prev.since.as_deref(), Some("HEAD~1"));
        let res_all = resolve_git_scope(Some(&tracked), None, true)
            .expect("all-coverage overrides diff scope");
        assert_eq!(res_all.scope, CoverageScope::File);
        assert_eq!(res_all.since, None);
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "tests header overlap, chain operand overlap, deletions, and comment-only diffs"
    )]
    fn hunk_overlap_should_match_headers_bodies_and_deletion_containment() {
        // 1. Edited `if` condition with written `else` marks `if_else`.
        let repo = temp_dir("hunk-if");
        init_repo(&repo.0);
        let file = repo.0.join("app.sisu");
        let before = "\
fn pick(a: i64) -> i64 {
    if a > 0 {
        1
    } else {
        2
    }
}
";
        let after = "\
fn pick(a: i64) -> i64 {
    if a >= 0 {
        1
    } else {
        2
    }
}
";
        write_and_commit(&repo.0, "app.sisu", before, "initial");
        std::fs::write(&file, after).unwrap();
        let scope = resolve_git_scope(Some(&file), None, false).unwrap();
        let (_, map) = numbered(after);
        let lines = LineIndex::new(after);
        let hits = vec![0u8; map.points.len()];
        let report = evaluate_coverage(&map, &hits, &scope, after, &lines, 100.0);
        assert!(
            report.misses.iter().any(|m| m.kind == CoverageKind::IfElse),
            "edited if condition should mark if_else: {:?}",
            report.misses
        );

        // 2. Edited middle operand of multi-line comparison chain marks short-circuit.
        let chain_before = "\
fn mid(x: i64, y: i64) -> i64 { x + y }
fn check(x: i64) -> bool {
    0 <= mid(
        x,
        1
    ) <= 100
}
";
        let chain_after = "\
fn mid(x: i64, y: i64) -> i64 { x + y }
fn check(x: i64) -> bool {
    0 <= mid(
        x,
        2
    ) <= 100
}
";
        write_and_commit(&repo.0, "chain.sisu", chain_before, "chain");
        let chain_file = repo.0.join("chain.sisu");
        std::fs::write(&chain_file, chain_after).unwrap();
        let scope = resolve_git_scope(Some(&chain_file), None, false).unwrap();
        let (_, map) = numbered(chain_after);
        let lines = LineIndex::new(chain_after);
        let hits = vec![0u8; map.points.len()];
        let report = evaluate_coverage(&map, &hits, &scope, chain_after, &lines, 100.0);
        assert!(
            report
                .misses
                .iter()
                .any(|m| m.kind == CoverageKind::CompareChainShortCircuit),
            "edited middle operand should mark compare_chain_short_circuit: {:?}",
            report.misses
        );

        // 3. Pure deletion inside `else` marks `if_else`, not `if_then`.
        let del_else_before = "\
fn f(b: bool) -> i64 {
    if b {
        1
    } else {
        let _tmp = 0
        2
    }
}
";
        let del_else_after = "\
fn f(b: bool) -> i64 {
    if b {
        1
    } else {
        2
    }
}
";
        write_and_commit(&repo.0, "del_else.sisu", del_else_before, "del_else");
        let del_else_file = repo.0.join("del_else.sisu");
        std::fs::write(&del_else_file, del_else_after).unwrap();
        let scope = resolve_git_scope(Some(&del_else_file), None, false).unwrap();
        let (_, map) = numbered(del_else_after);
        let lines = LineIndex::new(del_else_after);
        let hits = vec![0u8; map.points.len()];
        let report = evaluate_coverage(&map, &hits, &scope, del_else_after, &lines, 100.0);
        assert!(
            report.misses.iter().any(|m| m.kind == CoverageKind::IfElse),
            "pure deletion inside else should mark if_else: {:?}",
            report.misses
        );
        assert!(
            !report.misses.iter().any(|m| m.kind == CoverageKind::IfThen),
            "pure deletion inside else should not mark if_then: {:?}",
            report.misses
        );

        // 4. Pure deletion between two untouched one-line functions marks neither neighbour.
        let del_mid_before = "\
fn first() -> i64 { 1 }
fn middle() -> i64 { 2 }
fn last() -> i64 { 3 }
";
        let del_mid_after = "\
fn first() -> i64 { 1 }
fn last() -> i64 { 3 }
";
        write_and_commit(&repo.0, "del_mid.sisu", del_mid_before, "del_mid");
        let del_mid_file = repo.0.join("del_mid.sisu");
        std::fs::write(&del_mid_file, del_mid_after).unwrap();
        let scope = resolve_git_scope(Some(&del_mid_file), None, false).unwrap();
        assert_eq!(scope.scope, CoverageScope::Diff("HEAD".to_owned()));
        let (_, map) = numbered(del_mid_after);
        let lines = LineIndex::new(del_mid_after);
        let hits = vec![0u8; map.points.len()];
        let report = evaluate_coverage(&map, &hits, &scope, del_mid_after, &lines, 100.0);
        assert_eq!(report.required, 0, "neither neighbour should be marked");
        assert_eq!(report.covered, 0);
        assert!((report.pct - 100.0).abs() < f64::EPSILON);
        assert!(report.passed);
        assert_eq!(report.misses, []);

        // 5. Pure deletion before line 1 (+0,0) keeps Diff and matches no point.
        let del_top_before = "// removed header\nfn only() -> i64 { 1 }\n";
        let del_top_after = "fn only() -> i64 { 1 }\n";
        write_and_commit(&repo.0, "del_top.sisu", del_top_before, "del_top");
        let del_top_file = repo.0.join("del_top.sisu");
        std::fs::write(&del_top_file, del_top_after).unwrap();
        let scope = resolve_git_scope(Some(&del_top_file), None, false).unwrap();
        assert_eq!(scope.scope, CoverageScope::Diff("HEAD".to_owned()));
        let (_, map) = numbered(del_top_after);
        let lines = LineIndex::new(del_top_after);
        let hits = vec![0u8; map.points.len()];
        let report = evaluate_coverage(&map, &hits, &scope, del_top_after, &lines, 100.0);
        assert_eq!(report.required, 0);
        assert!(report.passed);

        // 6. Comment-only dirty diff keeps Diff with 0/0 = 100.0%.
        let comment_before = "// old comment\nfn only() -> i64 { 1 }\n";
        let comment_after = "// new comment\nfn only() -> i64 { 1 }\n";
        write_and_commit(&repo.0, "comment.sisu", comment_before, "comment");
        let comment_file = repo.0.join("comment.sisu");
        std::fs::write(&comment_file, comment_after).unwrap();
        let scope = resolve_git_scope(Some(&comment_file), None, false).unwrap();
        assert_eq!(scope.scope, CoverageScope::Diff("HEAD".to_owned()));
        assert_eq!(scope.since.as_deref(), Some("HEAD"));
        let (_, map) = numbered(comment_after);
        let lines = LineIndex::new(comment_after);
        let hits = vec![0u8; map.points.len()];
        let report = evaluate_coverage(&map, &hits, &scope, comment_after, &lines, 100.0);
        assert_eq!(report.scope, CoverageScope::Diff("HEAD".to_owned()));
        assert_eq!(report.since.as_deref(), Some("HEAD"));
        assert_eq!(report.required, 0);
        assert_eq!(report.covered, 0);
        assert!((report.pct - 100.0).abs() < f64::EPSILON);
        assert!(report.passed);
    }

    #[test]
    fn merge_and_threshold_should_compute_coverage_and_source_order_misses() {
        // Non-ASCII literal before `if` ensures column counts characters, not bytes.
        let src = "\
fn a(x: i64) -> i64 {
    let _ = \"ä\"; if x > 0 { 1 } else { 2 }
    match x {
        n if n > 0 => n
        _ => 0
    }
}
fn b() -> i64 { 2 }
";
        let (_, map) = numbered(src);
        let lines = LineIndex::new(src);
        let scope = resolve_git_scope(None, None, true).unwrap();

        let len = map.points.len();
        assert!(len >= 4, "expected at least 4 coverage points, got {len}");
        let mut a = vec![0u8; len];
        let mut b = vec![0u8; len];
        // Hit first two points across separate bitmaps; leave the rest uncovered.
        a[0] = 1;
        b[1] = 1;
        let merged = merge_bitmaps(len, &[&a, &b]);
        assert_eq!(&merged[..2], &[1, 1]);
        assert!(merged[2..].iter().all(|&bit| bit == 0));

        // Exact empty merge produces all zeroes.
        assert_eq!(merge_bitmaps(3, &[]), vec![0, 0, 0]);

        let expected_pct = (2.0 * 100.0) / f64::from(u32::try_from(len).unwrap());
        let pass_report = evaluate_coverage(&map, &merged, &scope, src, &lines, expected_pct);
        assert_eq!(pass_report.scope, CoverageScope::File);
        assert_eq!(pass_report.since, None);
        assert_eq!(pass_report.covered, 2);
        assert_eq!(pass_report.required, len);
        assert!((pass_report.pct - expected_pct).abs() < f64::EPSILON);
        assert!(pass_report.passed);

        let fail_report =
            evaluate_coverage(&map, &merged, &scope, src, &lines, expected_pct + 0.01);
        assert!(!fail_report.passed);

        // Verify misses are sorted in source order (line, column).
        let positions: Vec<(usize, usize)> = fail_report
            .misses
            .iter()
            .map(|m| (m.line, m.column))
            .collect();
        let mut sorted = positions.clone();
        sorted.sort_unstable();
        assert_eq!(positions, sorted, "misses should be in source order");
        assert!(
            fail_report
                .misses
                .iter()
                .all(|m| !m.snippet.is_empty() && !m.snippet.starts_with(' ')),
            "snippets should be trimmed non-empty source lines: {:?}",
            fail_report.misses
        );

        let if_else_miss = fail_report
            .misses
            .iter()
            .find(|m| m.kind == CoverageKind::IfElse)
            .expect("if_else should be missed");
        assert_eq!((if_else_miss.line, if_else_miss.column), (2, 33));

        // Empty coverage map passes with 100.0% regardless of threshold <= 100.0.
        let empty_report = evaluate_coverage(
            &CoverageMap::default(),
            &[],
            &scope,
            "",
            &LineIndex::new(""),
            100.0,
        );
        assert_eq!(empty_report.covered, 0);
        assert_eq!(empty_report.required, 0);
        assert!((empty_report.pct - 100.0).abs() < f64::EPSILON);
        assert!(empty_report.passed);
    }

    #[test]
    fn git_scope_should_treat_glob_filenames_literally() {
        let repo = temp_dir("literal-pathspec");
        init_repo(&repo.0);

        // Untracked `b[1].sisu` beside dirty tracked `b1.sisu` must resolve to File.
        let b1 = repo.0.join("b1.sisu");
        let b_bracket = repo.0.join("b[1].sisu");
        write_and_commit(&repo.0, "b1.sisu", "fn f() -> i64 { 1 }\n", "add b1");
        std::fs::write(&b1, "fn f() -> i64 { 2 }\n").unwrap();
        std::fs::write(&b_bracket, "fn g() -> i64 { 3 }\n").unwrap();
        let res = resolve_git_scope(Some(&b_bracket), None, false)
            .expect("untracked glob filename should resolve");
        assert_eq!(res.scope, CoverageScope::File);
        assert_eq!(res.since, None);

        // Clean tracked `a[1].sisu` beside dirty tracked `a1.sisu` must resolve to File.
        let a1 = repo.0.join("a1.sisu");
        let a_bracket = repo.0.join("a[1].sisu");
        write_and_commit(&repo.0, "a1.sisu", "fn h() -> i64 { 1 }\n", "add a1");
        write_and_commit(&repo.0, "a[1].sisu", "fn k() -> i64 { 1 }\n", "add a[1]");
        std::fs::write(&a1, "fn h() -> i64 { 2 }\n").unwrap();
        let res = resolve_git_scope(Some(&a_bracket), None, false)
            .expect("clean glob filename should resolve");
        assert_eq!(res.scope, CoverageScope::File);
        assert_eq!(res.since, None);

        // Deleted in HEAD then recreated untracked `c[1].sisu` beside dirty `c1.sisu` with
        // `--since HEAD~1` must still resolve to File via `--literal-pathspecs`.
        let c1 = repo.0.join("c1.sisu");
        let c_bracket = repo.0.join("c[1].sisu");
        write_and_commit(&repo.0, "c1.sisu", "fn m() -> i64 { 1 }\n", "add c1");
        write_and_commit(&repo.0, "c[1].sisu", "fn n() -> i64 { 1 }\n", "add c[1]");
        std::fs::remove_file(&c_bracket).unwrap();
        run_git(&repo.0, &["rm", "c[1].sisu"]);
        run_git(&repo.0, &["commit", "-m", "remove c[1]"]);
        std::fs::write(&c1, "fn m() -> i64 { 2 }\n").unwrap();
        std::fs::write(&c_bracket, "fn n() -> i64 { 3 }\n").unwrap();
        let res = resolve_git_scope(Some(&c_bracket), Some("HEAD~1"), false)
            .expect("recreated untracked glob filename should resolve");
        assert_eq!(res.scope, CoverageScope::File);
        assert_eq!(res.since, None);
    }

    #[test]
    fn coverage_numbering_should_cover_for_array_while_let_slice_pop_and_mut_call() {
        let src = "\
struct Box {
    v: i64
    fn bump(mut self, d: i64) { self.v += d }
}
fn walk_forms(mut xs: [i64], opt: i64?) -> i64 {
    let mut sum = 0
    for x in xs {
        sum += x
    }
    let mut cur = opt
    while let Some(v) = cur {
        sum += v
        cur = None
    }
    let part = xs[0..1]
    if let Some(p) = part.first() {
        sum += p
    }
    let _last = xs.pop()
    let mut b = Box(v: sum)
    b.bump(1)
    b.v
}
";
        let (_, map) = numbered(src);
        assert!(
            map.points.iter().any(|p| p.kind == CoverageKind::LoopBody),
            "expected loop_body for for-array/while-let: {map:?}"
        );
        assert!(
            map.points.iter().any(|p| p.kind == CoverageKind::LoopExit),
            "expected loop_exit for for-array/while-let: {map:?}"
        );
    }

    #[test]
    fn coverage_numbering_should_cover_safe_mut_call_read_parked_and_exact_qdot_spans() {
        // 1. `?.` `mut self` call on a struct must walk `safe.lets` and emit optional_chain pair.
        let src = "\
struct Counter {
    n: i64
    fn add(mut self, d: i64) { self.n += d }
}
fn bump(mut x: Counter?, b: bool) {
    x?.add(if b { 1 } else { 2 })
}
";
        let (_, map) = numbered(src);
        let opt_some = find_kind(&map, CoverageKind::OptionalChainSome);
        let opt_none = find_kind(&map, CoverageKind::OptionalChainNone);
        assert_eq!(pos(src, opt_some.span), "6:6");
        assert_eq!(pos(src, opt_none.span), "6:6");
        assert_eq!(slice(src, opt_some.span), "?.");
        let if_then = find_kind(&map, CoverageKind::IfThen);
        let if_else = find_kind(&map, CoverageKind::IfElse);
        assert_eq!(pos(src, if_then.span), "6:12");
        assert_eq!(pos(src, if_else.span), "6:23");

        // 2. `?.` `mut self` call on `(any I)?` must emit optional_chain pair.
        let src = "\
interface Inc {
    fn inc(mut self)
}
fn bump_any(mut x: (any Inc)?) {
    x?.inc()
}
";
        let (_, map) = numbered(src);
        let opt_some = find_kind(&map, CoverageKind::OptionalChainSome);
        let opt_none = find_kind(&map, CoverageKind::OptionalChainNone);
        assert_eq!(pos(src, opt_some.span), "5:6");
        assert_eq!(pos(src, opt_none.span), "5:6");

        // 3. Chained `?.` call routed through `ReadParked` beside unrelated `mut self` method.
        let src = "\
struct Other {
    v: i64
    fn m(mut self) { self.v += 1 }
}
struct B {
    v: i64
    fn m(self) -> i64 { self.v }
}
struct C { b: B? }
fn run_chain(c: C?) -> i64? {
    c?.b?.m()
}
";
        let (_, map) = numbered(src);
        let some_positions: Vec<_> = map
            .points
            .iter()
            .filter(|p| p.kind == CoverageKind::OptionalChainSome)
            .map(|p| pos(src, p.span))
            .collect();
        let none_positions: Vec<_> = map
            .points
            .iter()
            .filter(|p| p.kind == CoverageKind::OptionalChainNone)
            .map(|p| pos(src, p.span))
            .collect();
        assert_eq!(some_positions, vec!["11:6", "11:9"]);
        assert_eq!(none_positions, vec!["11:6", "11:9"]);

        // 4. Optional-chain write with `?.` inside a string literal before the real `?.`.
        let src = "\
struct Box { n: i64 }
fn idx(s: string) -> i64 { s.len() - 2 }
fn set_str(mut a: [Box?]) {
    a[idx(\"?.\")]?.n = 2
}
";
        let (_, map) = numbered(src);
        let opt_some = find_kind(&map, CoverageKind::OptionalChainSome);
        let opt_none = find_kind(&map, CoverageKind::OptionalChainNone);
        assert_eq!(pos(src, opt_some.span), "4:17");
        assert_eq!(pos(src, opt_none.span), "4:17");
        assert_eq!(slice(src, opt_some.span), "?.");
    }

    /// GIVEN exact-fraction coverage counts such as `29/50`, `23/40`, `57/100`, `58/100`,
    /// `0/0`, `2499/2500`, and thirds
    /// WHEN `evaluate_coverage` evaluates each ratio against exact thresholds
    /// THEN exact thresholds pass without IEEE 754 double-rounding underflow.
    #[test]
    fn evaluate_coverage_should_compute_exact_threshold_fractions_without_double_rounding() {
        let scope = resolve_git_scope(None, None, true).unwrap();
        let make_map = |n: usize| {
            let mut map = CoverageMap::default();
            for i in 0..n {
                map.points.push(CoveragePoint {
                    id: u32::try_from(i).unwrap(),
                    span: Span::new(0, 0),
                    body_span: None,
                    header_span: None,
                    kind: CoverageKind::FnEntry,
                });
            }
            map
        };
        let eval = |covered: usize, required: usize, min_cov: f64| {
            let map = make_map(required);
            let mut hits = vec![0u8; required];
            for hit in &mut hits[..covered] {
                *hit = 1;
            }
            evaluate_coverage(&map, &hits, &scope, "", &LineIndex::new(""), min_cov)
        };

        let r0 = eval(0, 0, 100.0);
        assert!(r0.passed);
        assert_eq!(r0.pct.to_bits(), 100.0_f64.to_bits());

        for (covered, required, threshold) in [
            (29, 50, 58.0),
            (23, 40, 57.5),
            (57, 100, 57.0),
            (58, 100, 58.0),
        ] {
            let r = eval(covered, required, threshold);
            assert!(
                r.passed,
                "expected {covered}/{required} to pass min_coverage={threshold}, got pct={}",
                r.pct
            );
            assert_eq!(
                r.pct.to_bits(),
                threshold.to_bits(),
                "expected exact {threshold} for {covered}/{required}, got {}",
                r.pct
            );
        }

        let r_near = eval(2499, 2500, 100.0);
        assert!(!r_near.passed);
        assert!(r_near.pct < 100.0);

        assert_eq!(eval(0, 3, 0.0).pct.to_bits(), 0.0_f64.to_bits());
        assert!(eval(1, 3, 33.3).passed);
        assert!(eval(2, 3, 66.6).passed);
    }

    #[test]
    fn walk_expr_should_instrument_call_value_callee_and_args() {
        // GIVEN a `CallValue` whose callee and argument contain `if` expressions
        let if_expr = || {
            tir::Expr::new(
                tir::ExprKind::If {
                    clauses: vec![tir::CondClause::Cond {
                        expr: tir::Expr::new(
                            tir::ExprKind::Bool(true),
                            crate::types::Type::BOOL,
                            Span::new(0, 0),
                        ),
                        cover: None,
                    }],
                    then_block: tir::Block {
                        stmts: Vec::new(),
                        value: None,
                        ty: crate::types::Type::UNIT,
                    },
                    else_block: Some(Box::new(tir::Block {
                        stmts: Vec::new(),
                        value: None,
                        ty: crate::types::Type::UNIT,
                    })),
                    cover: Some(Box::new(tir::BranchCover {
                        origin: tir::CoverOrigin::If,
                        then_span: Span::new(0, 0),
                        then_body: None,
                        else_span: Span::new(0, 0),
                        else_body: None,
                        header_span: None,
                        then_id: None,
                        else_id: None,
                    })),
                },
                crate::types::Type::UNIT,
                Span::new(0, 0),
            )
        };
        let mut call = tir::Expr::new(
            tir::ExprKind::CallValue {
                callee: Box::new(if_expr()),
                args: vec![if_expr()],
                modes: vec![tir::DynArgMode::Owned],
            },
            crate::types::Type::UNIT,
            Span::new(0, 0),
        );
        let mut map = CoverageMap::default();
        // WHEN walked by coverage instrumentation
        walk_expr(&mut map, &mut call);
        // THEN branches in both callee and argument are instrumented
        assert!(map.points.len() >= 4, "{:?}", map.points);
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "checks chained optional assign, compound, push, mut self, boxed node, and literal spans"
    )]
    fn coverage_numbering_should_record_every_qdot_in_chained_writes_and_mut_calls() {
        let cases: &[(&str, &str, &[&str])] = &[
            (
                "chained_assign",
                "\
struct B { c: i64 }
struct A { b: B? }
fn f(mut a: A?) {
    a?.b?.c = 1
}
",
                &["4:6", "4:9"],
            ),
            (
                "chained_compound_int",
                "\
struct B { c: i64 }
struct A { b: B? }
fn f(mut a: A?) {
    a?.b?.c += 2
}
",
                &["4:6", "4:9"],
            ),
            (
                "chained_compound_string",
                "\
struct B { s: string }
struct A { b: B? }
fn f(mut a: A?) {
    a?.b?.s += \"!\"
}
",
                &["4:6", "4:9"],
            ),
            (
                "chained_push_two_steps",
                "\
struct A { xs: [i64]? }
fn f(mut a: A?) {
    a?.xs?.push(7)
}
",
                &["3:6", "3:10"],
            ),
            (
                "chained_push_three_steps",
                "\
struct B { xs: [i64]? }
struct A { b: B? }
fn f(mut a: A?) {
    a?.b?.xs?.push(7)
}
",
                &["4:6", "4:9", "4:13"],
            ),
            (
                "chained_push_non_optional_array",
                "\
struct B { xs: [i64] }
struct A { b: B? }
fn f(mut a: A?) {
    a?.b?.xs?.push(7)
}
",
                &["4:6", "4:9"],
            ),
            (
                "chained_mut_self_struct",
                "\
struct B {
    c: i64
    fn bump(mut self) { self.c += 1 }
}
struct A { b: B? }
fn f(mut a: A?) {
    a?.b?.bump()
}
",
                &["7:6", "7:9"],
            ),
            (
                "chained_mut_self_any",
                "\
interface Inc { fn inc(mut self) }
struct Boxed { c: (any Inc)? }
fn f(mut b: Boxed?) {
    b?.c?.inc()
}
",
                &["4:6", "4:9"],
            ),
            (
                "chained_recursive_boxed_assign",
                "\
struct Node {
    val: i64
    next: Node?
}
fn f(mut n: Node?) {
    n?.next?.val = 9
}
",
                &["6:6", "6:12"],
            ),
            (
                // Contains a `?.` string literal before the real `?.` operators.
                "chained_assign_with_qdot_literal",
                "\
struct B { c: i64 }
struct A { b: B? }
fn idx(s: string) -> i64 { s.len() - 2 }
fn f(mut xs: [A?]) {
    xs[idx(\"?.\")]?.b?.c = 1
}
",
                &["5:18", "5:21"],
            ),
        ];

        for &(name, src, expected) in cases {
            let (_, map) = numbered(src);
            let some_points: Vec<_> = map
                .points
                .iter()
                .filter(|p| p.kind == CoverageKind::OptionalChainSome)
                .collect();
            let none_points: Vec<_> = map
                .points
                .iter()
                .filter(|p| p.kind == CoverageKind::OptionalChainNone)
                .collect();
            let some_pos: Vec<_> = some_points.iter().map(|p| pos(src, p.span)).collect();
            let none_pos: Vec<_> = none_points.iter().map(|p| pos(src, p.span)).collect();
            assert_eq!(some_pos, expected, "{name}: OptionalChainSome spans");
            assert_eq!(none_pos, expected, "{name}: OptionalChainNone spans");
            for p in some_points.iter().chain(none_points.iter()) {
                assert_eq!(slice(src, p.span), "?.", "{name}: span token slice");
            }
        }
    }

    #[test]
    fn coverage_helpers_should_handle_empty_spans_out_of_range_lines_and_while_let_loops() {
        let src = "hello\nworld";
        let lines = LineIndex::new(src);
        assert_eq!(span_lines(Span::new(5, 5), src, &lines), (1, 1));
        assert_eq!(line_snippet(src, &lines, 99), "");

        let prog = "\
fn next(mut i: i64) -> i64? {
    if i > 0 { i -= 1; i } else { None }
}
fn bump(mut x: i64) { x += 1 }
fn walk(mut n: i64, mut xs: [i64]) {
    while let v = next(mut n) {
        bump(mut xs[v])
    }
    while let Some(v) = next(mut n) {
        bump(mut xs[v])
    }
    let _ = match n {
        x if x > 0 => x
        _ => 0
    }
    loop {
        break
    }
}
";
        let (_, map) = numbered(prog);
        let kinds: Vec<_> = map.points.iter().map(|p| p.kind).collect();
        assert!(kinds.contains(&CoverageKind::LoopBody), "{kinds:?}");
        assert!(kinds.contains(&CoverageKind::LoopExit), "{kinds:?}");
    }
}
