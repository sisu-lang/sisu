"""Generate a deterministic UTF-8 log fixture for bench/log_aggregate."""

import argparse
import random
from pathlib import Path

SEED = 20261223
DEFAULT_LINES = 750_000
SHORT_LIMIT = 23
LONG_MIN = 32
LONG_MAX = 80
BATCH_SIZE = 10_000

LEVELS = ("INFO", "WARN", "ERROR", "DEBUG")
SERVICES = ("auth", "billing", "search", "ingest", "worker", "proxy", "cache", "mailer")
STATUSES = ("200", "201", "400", "404", "500", "503")
ALPHABET = tuple("abcdefghijklmnopqrstuvwxyz0123456789_-=:/")
UTF8_LETTERS = ("ä", "ö")


def make_payload(rng: random.Random, target_bytes: int, *, include_utf8: bool) -> str:
    """Build one non-whitespace token whose UTF-8 byte length equals target_bytes."""
    chars: list[str] = []
    size = 0
    if include_utf8 and target_bytes >= 2:
        ch = rng.choice(UTF8_LETTERS)
        chars.append(ch)
        size += 2
    while size < target_bytes:
        if include_utf8 and target_bytes - size >= 2 and rng.random() < 0.25:
            chars.append(rng.choice(UTF8_LETTERS))
            size += 2
        else:
            chars.append(rng.choice(ALPHABET))
            size += 1
    return "".join(chars)


def make_pools(rng: random.Random) -> tuple[list[str], list[str]]:
    """Precompute short (<= 23 bytes) and long (32-80 bytes) payload pools."""
    short_pool = [
        make_payload(rng, rng.randint(6, SHORT_LIMIT), include_utf8=(i % 3 == 0))
        for i in range(512)
    ]
    long_pool: list[str] = []
    for i in range(512):
        if i % 8 == 0:
            # 20 chars with heavy multi-byte UTF-8 = 36 bytes (> 23 bytes, <= 23 chars).
            token = "id_" + "äö" * 8 + "x"
        else:
            token = make_payload(rng, rng.randint(LONG_MIN, LONG_MAX), include_utf8=(i % 2 == 0))
        long_pool.append(token)
    return short_pool, long_pool


def build_timestamps() -> list[str]:
    """Return one day of second-precision UTC timestamps with no spaces."""
    return [
        f"2026-12-23T{h:02d}:{m:02d}:{s:02d}Z"
        for h in range(24)
        for m in range(60)
        for s in range(60)
    ]


def generate(out_path: Path, lines: int, mix: str) -> None:
    """Write deterministic log lines to out_path."""
    rng = random.Random(SEED)  # noqa: S311  deterministic benchmark fixture, not cryptography
    short_pool, long_pool = make_pools(rng)
    if mix == "short":
        payload_pool = short_pool
    elif mix == "long":
        payload_pool = long_pool
    else:
        payload_pool = short_pool + long_pool
    timestamps = build_timestamps()
    out_path.parent.mkdir(parents=True, exist_ok=True)
    ts_count = len(timestamps)
    with out_path.open("w", encoding="utf-8", newline="\n") as out:
        written = 0
        while written < lines:
            count = min(BATCH_SIZE, lines - written)
            batch = [
                f"{timestamps[(written + i) % ts_count]} "
                f"{rng.choice(LEVELS)} "
                f"{rng.choice(SERVICES)} "
                f"{rng.choice(STATUSES)} "
                f"{rng.choice(payload_pool)}"
                for i in range(count)
            ]
            out.write("\n".join(batch))
            out.write("\n")
            written += count


def main() -> None:
    """Parse arguments and write the log fixture."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", required=True, type=Path, help="Output file path.")
    parser.add_argument(
        "--lines",
        type=int,
        default=DEFAULT_LINES,
        help=f"Number of lines to write (default: {DEFAULT_LINES}).",
    )
    parser.add_argument(
        "--mix",
        choices=("mixed", "short", "long"),
        default="mixed",
        help="Payload length distribution (default: mixed).",
    )
    args = parser.parse_args()
    if args.lines < 0:
        parser.error("--lines must be non-negative")
    generate(args.out, args.lines, args.mix)


if __name__ == "__main__":
    main()
