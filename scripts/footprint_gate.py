#!/usr/bin/env python3
"""Check stripped binary size, peak RSS, and startup instructions against a baseline.

Usage: python3 scripts/footprint_gate.py [--sisu PATH] [--baseline FILE]
       [--out DIR] [--time-bound SECONDS]

The script builds `hello`, `binary_trees`, and `selfhost_lexer` with `--allocator system`, and
`hello` with the default `mimalloc` allocator. It strips each binary to measure size in bytes. It
runs each system binary under `/usr/bin/time -f "%M"` to measure peak RSS in KiB. It also runs
the system `hello` binary under callgrind to count startup instructions.

When `--sisu` is omitted, the script builds release `sisu` and both runtimes first. It prints a
table, writes `table.md` into `--out` on completion, and exits with code 1 on any failure.
"""

import argparse
import json
import re
import subprocess
import sys
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from compile_speed import Deadline, Fail
from count_instructions import total

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_SISU = "target/release/sisu"
DEFAULT_BASELINE = "scripts/footprint-baseline.json"
DEFAULT_OUT = "target/footprint"
# Module-level constant so tests can patch it cleanly.
TIME = "/usr/bin/time"
CARGO_BUILD = (
    "cargo",
    "build",
    "--release",
    "--quiet",
    "-p",
    "sisuc",
    "-p",
    "sisu-runtime-system",
    "-p",
    "sisu-runtime-mimalloc",
)
NUMBER_COLUMNS = (1, 2, 3)


@dataclass(frozen=True)
class Target:
    """One program build and the metrics to check for it."""

    name: str
    label: str
    allocator: str | None
    source: str
    stdin: str | None
    metrics: tuple[str, ...]


TARGETS = (
    Target(
        name="hello",
        label="hello (system)",
        allocator="system",
        source="bench/hello/main.sisu",
        stdin=None,
        metrics=("stripped_bytes", "peak_rss_kib", "startup_instructions"),
    ),
    Target(
        name="hello_mimalloc",
        label="hello (mimalloc)",
        allocator=None,
        source="bench/hello/main.sisu",
        stdin=None,
        metrics=("stripped_bytes",),
    ),
    Target(
        name="binary_trees",
        label="binary_trees (system)",
        allocator="system",
        source="bench/binary_trees/main.sisu",
        stdin=None,
        metrics=("stripped_bytes", "peak_rss_kib"),
    ),
    Target(
        name="selfhost_lexer",
        label="selfhost_lexer (system)",
        allocator="system",
        source="selfhost/lexer.sisu",
        stdin="bench/features/selfhost_lexer/input.sisu",
        metrics=("stripped_bytes", "peak_rss_kib"),
    ),
)

METRIC_LABELS = {
    "stripped_bytes": "stripped bytes",
    "peak_rss_kib": "peak RSS (KiB)",
    "startup_instructions": "startup instructions",
}


@dataclass(frozen=True)
class Tolerance:
    """Allowed growth over a baseline value."""

    percent: int
    min_delta: int


@dataclass(frozen=True)
class Row:
    """One measured metric row in the output table."""

    metric: str
    measured: int
    baseline: int
    limit: int
    result: str


def require_non_negative_int(value: object, what: str) -> int:
    """Return `value` as a non-negative int, or raise Fail."""
    if not isinstance(value, int) or isinstance(value, bool) or value < 0:
        raise Fail(what)
    return value


def load_baseline(path: Path) -> tuple[dict[str, Tolerance], dict[tuple[str, str], int]]:
    """Load and validate tolerances and baselines from `path`."""
    try:
        raw: Any = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as e:
        raise Fail(f"baseline {path}: {e}") from None
    if not isinstance(raw, dict):
        raise Fail(f"baseline {path}: top-level value must be an object")
    raw_tols = raw.get("tolerances")
    raw_metrics = raw.get("metrics")
    if not isinstance(raw_tols, dict) or not isinstance(raw_metrics, dict):
        raise Fail(f"baseline {path}: missing tolerances or metrics object")
    tolerances: dict[str, Tolerance] = {}
    for metric_key in METRIC_LABELS:
        entry = raw_tols.get(metric_key)
        if not isinstance(entry, dict):
            raise Fail(f"baseline {path}: missing tolerance for {metric_key}")
        pct = require_non_negative_int(
            entry.get("percent"), f"baseline {path}: invalid {metric_key}.percent"
        )
        min_delta = require_non_negative_int(
            entry.get("min_delta"), f"baseline {path}: invalid {metric_key}.min_delta"
        )
        tolerances[metric_key] = Tolerance(percent=pct, min_delta=min_delta)
    baselines: dict[tuple[str, str], int] = {}
    for target in TARGETS:
        entry = raw_metrics.get(target.name)
        if not isinstance(entry, dict):
            raise Fail(f"baseline {path}: missing metrics for {target.name}")
        for metric_key in target.metrics:
            val = require_non_negative_int(
                entry.get(metric_key), f"baseline {path}: invalid {target.name}.{metric_key}"
            )
            baselines[(target.name, metric_key)] = val
    return tolerances, baselines


def limit_for(baseline: int, tol: Tolerance) -> int:
    """Return the maximum allowed value for `baseline` under `tol`."""
    return baseline + max((baseline * tol.percent) // 100, tol.min_delta)


def build_program(deadline: Deadline, sisu: str, target: Target, out: Path) -> Path:
    """Compile `target` into `out` and return the executable path."""
    exe = out / target.name
    cmd: list[str | Path] = [sisu, "build", "-O2", "--codegen-units", "1"]
    if target.allocator is not None:
        cmd.extend(["--allocator", target.allocator])
    cmd.extend(["-o", exe, ROOT / target.source])
    deadline.run(cmd, f"build {target.name}")
    return exe


def measure_stripped_bytes(deadline: Deadline, exe: Path) -> int:
    """Strip `exe` and return the stripped file size in bytes."""
    stripped = exe.with_name(f"{exe.name}.stripped")
    deadline.run(["strip", "-o", stripped, exe], f"strip {exe.name}")
    try:
        return stripped.stat().st_size
    except OSError as e:
        raise Fail(f"strip {exe.name}: {e}") from None


def measure_peak_rss_kib(deadline: Deadline, exe: Path, stdin_path: Path | None) -> int:
    """Run `exe` under `TIME` and return its peak RSS in KiB."""
    rss_file = exe.with_name(f"{exe.name}.rss")
    cmd: list[str | Path] = [TIME, "-f", "%M", "-o", rss_file, exe]
    if stdin_path is not None:
        try:
            with stdin_path.open(encoding="utf-8") as source:
                deadline.run(cmd, f"time {exe.name}", stdin=source, stdout=subprocess.DEVNULL)
        except OSError as e:
            raise Fail(f"time {exe.name}: {stdin_path}: {e}") from None
    else:
        deadline.run(cmd, f"time {exe.name}", stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL)
    try:
        rss_text = rss_file.read_text(encoding="utf-8").strip()
    except OSError as e:
        raise Fail(f"time {exe.name}: {e}") from None
    if not re.fullmatch(r"\d+", rss_text):
        raise Fail(f"time {exe.name}: invalid peak RSS output: {rss_text!r}")
    return int(rss_text)


def measure_startup_instructions(deadline: Deadline, exe: Path) -> int:
    """Run `exe` under callgrind and return its collected instruction count."""
    cmd: list[str | Path] = [
        "valgrind",
        "--tool=callgrind",
        "--callgrind-out-file=/dev/null",
        exe,
    ]
    result = deadline.run(
        cmd, f"callgrind {exe.name}", stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL
    )
    return total(result.stderr)


def measure_target(deadline: Deadline, sisu: str, target: Target, out: Path) -> dict[str, int]:
    """Build `target` and measure all requested metrics for it."""
    exe = build_program(deadline, sisu, target, out)
    stdin_path = ROOT / target.stdin if target.stdin is not None else None
    measured: dict[str, int] = {}
    for metric_key in target.metrics:
        if metric_key == "stripped_bytes":
            measured[metric_key] = measure_stripped_bytes(deadline, exe)
        elif metric_key == "peak_rss_kib":
            measured[metric_key] = measure_peak_rss_kib(deadline, exe, stdin_path)
        elif metric_key == "startup_instructions":
            measured[metric_key] = measure_startup_instructions(deadline, exe)
    return measured


def format_table(rows: list[Row]) -> str:
    """Return a plain aligned text table for `rows`."""
    head = ("metric", "measured", "baseline", "limit", "result")
    body = [
        (r.metric, f"{r.measured:,}", f"{r.baseline:,}", f"{r.limit:,}", r.result) for r in rows
    ]
    widths = [max(len(line[i]) for line in [head, *body]) for i in range(len(head))]
    return "\n".join(
        "  ".join(
            cell.rjust(w)
            if i in NUMBER_COLUMNS
            else (cell if i == len(head) - 1 else cell.ljust(w))
            for i, (cell, w) in enumerate(zip(line, widths, strict=True))
        )
        for line in [head, *body]
    )


def format_markdown(rows: list[Row]) -> str:
    """Return a Markdown section and table for `rows`."""
    lines = [
        "### Footprint ratchet",
        "",
        "| metric | measured | baseline | limit | result |",
        "| --- | ---: | ---: | ---: | --- |",
        *(
            f"| {r.metric} | {r.measured:,} | {r.baseline:,} | {r.limit:,} | {r.result} |"
            for r in rows
        ),
    ]
    return "\n".join(lines) + "\n"


def main(argv: list[str]) -> int:
    """Run the footprint ratchet with `argv`, and return the exit code."""
    parser = argparse.ArgumentParser(
        description="Check stripped binary size, peak RSS, and startup instructions."
    )
    parser.add_argument("--sisu", help="path to sisu; builds release binaries when omitted")
    parser.add_argument(
        "--baseline",
        type=Path,
        default=ROOT / DEFAULT_BASELINE,
        help="path to the JSON baseline",
    )
    parser.add_argument(
        "--out",
        type=Path,
        default=ROOT / DEFAULT_OUT,
        help="output directory for artifacts and table.md",
    )
    parser.add_argument("--time-bound", type=float, default=600, help="seconds for the whole run")
    args = parser.parse_args(argv)
    deadline = Deadline(args.time_bound)
    try:
        out = args.out.resolve()
        (out / "table.md").unlink(missing_ok=True)
        tolerances, baselines = load_baseline(args.baseline)
        out.mkdir(parents=True, exist_ok=True)
        sisu = args.sisu
        if sisu is None:
            deadline.run(CARGO_BUILD, "cargo build", cwd=ROOT)
            sisu = str(ROOT / DEFAULT_SISU)
        rows: list[Row] = []
        for target in TARGETS:
            measured = measure_target(deadline, sisu, target, out)
            for metric_key in target.metrics:
                base = baselines[(target.name, metric_key)]
                limit = limit_for(base, tolerances[metric_key])
                val = measured[metric_key]
                status = "pass" if val <= limit else "FAIL"
                rows.append(
                    Row(
                        metric=f"{target.label} {METRIC_LABELS[metric_key]}",
                        measured=val,
                        baseline=base,
                        limit=limit,
                        result=status,
                    )
                )
        print(format_table(rows))
        (out / "table.md").write_text(format_markdown(rows), encoding="utf-8")
    except (Fail, OSError) as e:
        print(f"footprint_gate: {e}", file=sys.stderr)
        return 1
    return 1 if any(r.result != "pass" for r in rows) else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
