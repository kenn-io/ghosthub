#!/usr/bin/env python3
"""Check Swift unit tests for wall-clock timing measurements and elapsed assertions."""

from __future__ import annotations

import argparse
from pathlib import Path
import re
import sys

CLOCK_MEASURE_RE = re.compile(r"\b(?:ContinuousClock|SuspendingClock)\s*\(\s*\)\s*\.measure\b")
CLOCK_EXPECT_RE = re.compile(
    r"(?:#expect|XCTAssert(?:True|LessThan|LessThanOrEqual|GreaterThan|GreaterThanOrEqual))\s*\([^)]*(?:ContinuousClock|SuspendingClock)\.now\s*-"
)
IGNORE_MARKER = "kennlint:ignore benchtest:"


def is_suppressed(lines: list[str], index: int) -> bool:
    for idx in (index, index - 1):
        if 0 <= idx < len(lines):
            _, sep, rest = lines[idx].partition(IGNORE_MARKER)
            if sep and rest.strip():
                return True
    return False


def scan_file(path: Path) -> list[str]:
    lines = path.read_text(encoding="utf-8").splitlines()
    findings: list[str] = []
    for index, raw in enumerate(lines):
        code = raw.split("//", 1)[0]
        if (CLOCK_MEASURE_RE.search(code) or CLOCK_EXPECT_RE.search(code)) and not is_suppressed(lines, index):
            findings.append(
                f"{path}:{index + 1}: wall-clock timing check in Swift unit test; assert deterministic state or errors instead"
            )
    return findings


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("paths", nargs="+", type=Path)
    args = parser.parse_args()

    findings: list[str] = []
    for raw in args.paths:
        files = [raw] if raw.is_file() else sorted(raw.rglob("*Tests.swift"))
        for file_path in files:
            findings.extend(scan_file(file_path))

    for finding in findings:
        print(finding, file=sys.stderr)
    return 1 if findings else 0


if __name__ == "__main__":
    raise SystemExit(main())
