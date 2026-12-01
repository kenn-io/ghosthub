#!/usr/bin/env python3
"""Check that a pull request title is a Conventional Commit subject.

PRs squash-merge, so the title becomes the commit subject on main and the
line nightly release notes show. AGENTS.md lists the allowed types.
"""

from __future__ import annotations

import re
import sys

TYPES = ("feat", "fix", "perf", "refactor", "test", "docs", "build", "ci", "chore")

TITLE = re.compile(
    rf"^(?:{'|'.join(TYPES)})"  # type
    r"(?:\([a-z0-9][a-z0-9-]*\))?"  # optional scope, such as (rust-port)
    r"!?"  # optional breaking-change marker
    r": \S"  # colon, one space, then the summary
)


def problem(title: str) -> str | None:
    """Return why the title is not accepted, or None when it is."""
    if TITLE.match(title):
        return None
    return (
        f"PR title {title!r} is not a Conventional Commit subject.\n"
        "Use `type(scope): summary`, where type is one of "
        f"{', '.join(TYPES)}. The scope is optional; add `!` before the colon "
        "for a breaking change. See 'Commit messages' in AGENTS.md."
    )


def main(argv: list[str]) -> int:
    if len(argv) != 2:
        print("usage: check_pr_title.py <title>", file=sys.stderr)
        return 2
    message = problem(argv[1])
    if message:
        print(message, file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
