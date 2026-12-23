import os
import subprocess
from pathlib import Path

import pytest
from nightly_release_notes import render_notes


@pytest.fixture(autouse=True)
def isolated_git_environment(monkeypatch, tmp_path):
    for name in tuple(os.environ):
        if name.startswith("GIT_"):
            monkeypatch.delenv(name)
    config = tmp_path / "gitconfig"
    config.write_text("", encoding="utf-8")
    monkeypatch.setenv("GIT_CONFIG_GLOBAL", str(config))
    monkeypatch.setenv("GIT_CONFIG_NOSYSTEM", "1")


def git(repo: Path, *args: str) -> str:
    result = subprocess.run(
        ["git", "-C", repo, *args],
        check=True,
        text=True,
        capture_output=True,
    )
    return result.stdout.strip()


def make_git_history(tmp_path: Path) -> tuple[Path, str, str, str]:
    repo = tmp_path / "repository"
    repo.mkdir()
    git(repo, "init")
    git(repo, "config", "user.name", "Nightly Test")
    git(repo, "config", "user.email", "nightly@example.test")
    commits = []
    for index, subject in enumerate(
        ("Initial source", "Fix attachment", "Reduce refresh work")
    ):
        (repo / "source.txt").write_text(str(index), encoding="utf-8")
        git(repo, "add", "source.txt")
        git(repo, "commit", "-m", subject)
        commits.append(git(repo, "rev-parse", "HEAD"))
    return repo, commits[0], commits[1], commits[2]


def test_notes_cover_each_commit_after_the_previous_nightly(tmp_path):
    repo, previous_sha, first_sha, source_sha = make_git_history(tmp_path)

    notes = render_notes(
        repository="kenn-io/ghosthub",
        source_sha=source_sha,
        previous_source_sha=previous_sha,
        built_at="2026-08-13T08:00:00Z",
        repo_path=repo,
    )

    assert f"Ghosthub Nightly · 2026-08-13 · {source_sha[:8]}" in notes
    assert notes.splitlines()[-2:] == [
        f"- {git(repo, 'rev-parse', '--short', first_sha)} Fix attachment",
        f"- {git(repo, 'rev-parse', '--short', source_sha)} Reduce refresh work",
    ]
    assert "Initial source" not in notes
    assert (
        f"https://github.com/kenn-io/ghosthub/compare/"
        f"{previous_sha}...{source_sha}"
    ) in notes


def test_notes_fall_back_to_the_source_commit_without_an_ancestor(tmp_path):
    repo, previous_sha, _, source_sha = make_git_history(tmp_path)
    git(repo, "checkout", "--detach", previous_sha)
    (repo / "side.txt").write_text("side", encoding="utf-8")
    git(repo, "add", "side.txt")
    git(repo, "commit", "-m", "Side branch only")
    side_sha = git(repo, "rev-parse", "HEAD")

    without_previous = render_notes(
        repository="kenn-io/ghosthub",
        source_sha=source_sha,
        previous_source_sha=None,
        built_at="2026-08-13T08:00:00Z",
        repo_path=repo,
    )
    unrelated_previous = render_notes(
        repository="kenn-io/ghosthub",
        source_sha=source_sha,
        previous_source_sha=side_sha,
        built_at="2026-08-13T08:00:00Z",
        repo_path=repo,
    )

    for notes in (without_previous, unrelated_previous):
        assert "Reduce refresh work" in notes
        assert "Fix attachment" not in notes
        assert (
            f"https://github.com/kenn-io/ghosthub/commit/{source_sha}"
        ) in notes


def test_notes_reject_a_malformed_source_revision(tmp_path):
    repo, _, _, _ = make_git_history(tmp_path)

    with pytest.raises(ValueError, match="source_sha"):
        render_notes(
            repository="kenn-io/ghosthub",
            source_sha="abc123",
            previous_source_sha=None,
            built_at="2026-08-13T08:00:00Z",
            repo_path=repo,
        )
