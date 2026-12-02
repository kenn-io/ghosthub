import hashlib
import os
import shlex
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

SCRIPT = Path(__file__).resolve().parents[2] / "tools" / "verify_release_candidate.sh"
DMG = "Ghosthub_1.2.3_macos_arm64.dmg"
PAYLOAD = b"not a disk image"


def run(
    artifacts: Path, version: str = "1.2.3", env: dict | None = None
) -> subprocess.CompletedProcess:
    return subprocess.run(
        ["/bin/sh", SCRIPT, artifacts, version],
        capture_output=True,
        text=True,
        check=False,
        env=env,
    )


def write_artifacts(directory: Path, recorded_digest: str) -> Path:
    dmg = directory / DMG
    dmg.write_bytes(PAYLOAD)
    line = f"{recorded_digest}  {DMG}\n"
    (directory / f"{DMG}.sha256").write_text(line)
    (directory / "SHA256SUMS").write_text(line)
    return dmg


def test_rejects_a_dmg_whose_checksum_does_not_match(tmp_path):
    dmg = write_artifacts(tmp_path, "0" * 64)

    result = run(tmp_path)

    assert result.returncode == 1
    assert f"FAIL: {DMG}.sha256 does not match" in result.stderr
    if sys.platform == "darwin":
        # Rejected before the file is quarantined, mounted, or assessed.
        assert "com.apple.quarantine" not in subprocess.run(
            ["xattr", dmg], capture_output=True, text=True, check=False
        ).stdout


def test_rejects_a_missing_dmg_for_the_requested_version(tmp_path):
    write_artifacts(tmp_path, "0" * 64)

    result = run(tmp_path, version="9.9.9")

    assert result.returncode == 1
    assert "Ghosthub_9.9.9_macos_arm64.dmg is missing" in result.stderr


def test_reports_missing_developer_tools_instead_of_a_bad_ticket(tmp_path):
    artifacts = tmp_path / "artifacts"
    artifacts.mkdir()
    write_artifacts(artifacts, hashlib.sha256(PAYLOAD).hexdigest())
    # A PATH with the checksum tool but no xcrun, as on a Mac without Xcode
    # or the Command Line Tools.
    tools = tmp_path / "bin"
    tools.mkdir()
    (tools / "shasum").symlink_to(shutil.which("shasum"))

    result = run(artifacts, env={**os.environ, "PATH": str(tools)})

    assert result.returncode == 1
    assert "FAIL: stapler is unavailable" in result.stderr
    assert "notarization ticket" not in result.stderr


@pytest.mark.skipif(sys.platform != "darwin", reason="needs Apple's stapler")
def test_rejects_a_dmg_without_a_notarization_ticket(tmp_path):
    write_artifacts(tmp_path, hashlib.sha256(PAYLOAD).hexdigest())

    result = run(tmp_path)

    assert result.returncode == 1
    assert "FAIL: the DMG has no valid notarization ticket" in result.stderr


def test_pins_both_developer_id_teams_and_fails_closed_on_mismatch(
    tmp_path: Path,
) -> None:
    artifacts = tmp_path / "artifacts"
    artifacts.mkdir()
    write_artifacts(artifacts, hashlib.sha256(PAYLOAD).hexdigest())

    tools = tmp_path / "bin"
    tools.mkdir()
    codesign_args_log = tmp_path / "codesign_args.txt"
    kwt_ran_marker = tmp_path / "kwt_ran"
    quoted_log = shlex.quote(str(codesign_args_log))
    quoted_marker = shlex.quote(str(kwt_ran_marker))

    stubs = {
        "xcrun": "#!/bin/sh\nexit 0\n",
        "xattr": "#!/bin/sh\nexit 0\n",
        "spctl": "#!/bin/sh\necho 'source=Notarized Developer ID'\n",
        "hdiutil": (
            "#!/bin/sh\n"
            'if [ "$1" = "attach" ]; then\n'
            '    while [ "$#" -gt 0 ]; do\n'
            '        if [ "$1" = "-mountpoint" ]; then\n'
            '            mountpoint="$2"\n'
            "            break\n"
            "        fi\n"
            "        shift\n"
            "    done\n"
            '    mkdir -p "$mountpoint/Ghosthub.app/Contents/Helpers"\n'
            f'    printf "#!/bin/sh\\ntouch %s\\n" {quoted_marker} '
            '> "$mountpoint/Ghosthub.app/Contents/Helpers/kwt"\n'
            '    chmod +x "$mountpoint/Ghosthub.app/Contents/Helpers/kwt"\n'
            'elif [ "$1" = "detach" ]; then\n'
            '    rm -rf "$3/Ghosthub.app"\n'
            "fi\n"
        ),
        "codesign": (
            "#!/bin/sh\n"
            'for arg in "$@"; do\n'
            '    case "$arg" in\n'
            "        -R=*)\n"
            f'            printf "%s\\n" "$@" > {quoted_log}\n'
            "            exit 1\n"
            "            ;;\n"
            "    esac\n"
            "done\n"
            "exit 0\n"
        ),
    }
    for name, content in stubs.items():
        script = tools / name
        script.write_text(content, encoding="utf-8")
        script.chmod(0o755)

    env = {**os.environ, "PATH": f"{tools}{os.pathsep}{os.environ['PATH']}"}
    result = run(artifacts, env=env)

    assert result.returncode == 1
    assert (
        "FAIL: Ghosthub.app is not com.ghosthub signed by Developer ID team "
        "2YMZH84KR8 or F5VF635APT"
    ) in result.stderr
    logged_args = codesign_args_log.read_text(encoding="utf-8").splitlines()
    assert len(logged_args) == 3
    assert logged_args[0] == "--verify"
    assert logged_args[1] == (
        '-R=anchor apple generic and identifier "com.ghosthub" '
        'and (certificate leaf[subject.OU] = "2YMZH84KR8" '
        'or certificate leaf[subject.OU] = "F5VF635APT")'
    )
    assert logged_args[2].endswith("/Ghosthub.app")
    assert not kwt_ran_marker.exists()
