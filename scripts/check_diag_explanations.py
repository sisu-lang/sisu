"""Check that JSON diagnostic snapshots match the changed `docs/diagnostics/*.md` files.

Usage: python3 check_diag_explanations.py FILE.md...
"""

import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DIAG_DOC = re.compile(r"(?:^|/)docs/diagnostics/([EW]\d{4})\.md$")
SNAPSHOT_DIRS = (
    "crates/sisuc/tests/diagnostics",
    "site/programs/diagnostics",
    "site/programs/explanations",
)


def _check_json_file(path: Path, expected: dict[str, str], root: Path) -> int:
    """Flag stale diagnostic explanations inside one JSON snapshot file."""
    bad = 0
    for line in path.read_text(encoding="utf-8").splitlines():
        if '"explanations"' not in line:
            continue
        obj = json.loads(line)
        if not isinstance(obj, dict):
            continue
        explanations = obj.get("explanations", {})
        if not isinstance(explanations, dict):
            continue
        for code, actual in explanations.items():
            if (want := expected.get(code)) is not None and actual != want:
                rel_path = path.relative_to(root)
                print(f"{rel_path}: stale explanation for {code}; run make bless")
                bad = 1
    return bad


def main(argv: list[str], *, root: Path = ROOT) -> int:
    """Compare changed diagnostic docs against snapshot JSON explanations."""
    expected: dict[str, str] = {}
    for arg in argv:
        normalized = arg.replace("\\", "/")
        match = DIAG_DOC.search(normalized)
        if match is None:
            continue
        doc_path = Path(arg) if Path(arg).is_absolute() else root / arg
        expected[match.group(1)] = doc_path.read_text(encoding="utf-8")
    if not expected:
        return 0
    bad = 0
    for rel_dir in SNAPSHOT_DIRS:
        scan_dir = root / rel_dir
        if not scan_dir.is_dir():
            continue
        for json_path in sorted(scan_dir.glob("*.json")):
            bad |= _check_json_file(json_path, expected, root)
    return bad


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
