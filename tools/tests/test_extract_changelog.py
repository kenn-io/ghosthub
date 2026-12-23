import pytest
from extract_changelog import ChangelogError, extract_release_notes


def test_extracts_the_exact_release_section():
    changelog = """# Changelog

## [Unreleased]

## [1.2.0] - 2026-07-31

### Added

- Restored windows.

### Fixed

- Preserved exact tmux sockets.

## [1.1.0] - 2026-07-01

### Fixed

- Older fix.
"""

    notes = extract_release_notes(
        changelog,
        version="1.2.0",
        release_url="https://github.com/kenn-io/ghosthub/releases/tag/v1.2.0",
    )

    assert notes.startswith("# Ghosthub 1.2.0\n\n")
    assert "### Added\n\n- Restored windows." in notes
    assert "### Fixed\n\n- Preserved exact tmux sockets." in notes
    assert "Older fix" not in notes
    assert "releases/tag/v1.2.0" in notes


@pytest.mark.parametrize(
    "changelog",
    [
        "# Changelog\n\n## [1.1.0] - 2026-07-01\n\n### Fixed\n\n- Old.\n",
        "# Changelog\n\n## [1.2.0] - 2026-07-31\n\n## [1.2.0] - 2026-07-31\n",
        "# Changelog\n\n## [1.2.0] - 2026-07-31\n\n",
        "# Changelog\n\n## [1.2.0]\n\n### Fixed\n\n- Missing date.\n",
        "# Changelog\n\n## [1.2.0] - 2026-07-31\n\nRelease prose without a subsection or list.\n",
    ],
)
def test_rejects_unusable_release_sections(changelog):
    with pytest.raises(ChangelogError):
        extract_release_notes(
            changelog,
            version="1.2.0",
            release_url="https://example.test/v1.2.0",
        )
