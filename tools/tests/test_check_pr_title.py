from __future__ import annotations

import subprocess
import sys
from pathlib import Path

import pytest

from check_pr_title import problem

SCRIPT = Path(__file__).resolve().parents[1] / "check_pr_title.py"


@pytest.mark.parametrize(
    "title",
    [
        "feat(projects): expand ~ when adding or locating projects",
        "fix(ssh): keep reconnecting when route resolution times out offline",
        "feat(rust-port): connect Windows SSH hosts natively without WSL",
        "docs: say that changelog entries, not commit types, make release notes",
        "chore(release): prepare Ghosthub 0.14.0 release and docs",
        "feat(api)!: remove v1",
        "refactor!: drop the legacy sidebar",
    ],
)
def test_accepts_conventional_titles(title: str) -> None:
    assert problem(title) is None


@pytest.mark.parametrize(
    "title",
    [
        "Hello, Ghosthub",
        "Fix workspace startup and guarded directory opens",
        "feature(sidebar): browse folders",
        "Feat(sidebar): browse folders",
        "fix(Sidebar): browse folders",
        "fix(): empty scope",
        "fix:no space",
        "fix: ",
        "fix(sidebar) : stray space",
        'Revert "feat(sidebar): browse folders"',
        "",
    ],
)
def test_rejects_other_titles(title: str) -> None:
    assert problem(title) is not None


def test_command_reports_the_problem() -> None:
    result = subprocess.run(
        [sys.executable, str(SCRIPT), "Update the sidebar"],
        capture_output=True,
        text=True,
        check=False,
    )

    assert result.returncode == 1
    assert "type(scope): summary" in result.stderr


def test_command_accepts_a_valid_title() -> None:
    result = subprocess.run(
        [sys.executable, str(SCRIPT), "ci: check pull request titles"],
        capture_output=True,
        text=True,
        check=False,
    )

    assert result.returncode == 0
    assert result.stderr == ""
