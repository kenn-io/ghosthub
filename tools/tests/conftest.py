import os
import shutil
from collections.abc import Iterator
from pathlib import Path

import pytest


@pytest.fixture
def watchdog_timeout(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Iterator[str]:
    """Start each watchdog's countdown only after its command is ready."""
    python = shutil.which("python3")
    assert python is not None
    timeout = "1"
    shim = tmp_path / "python3"
    # The watchdog gets the timeout and process group after python3 -c CODE.
    # Consume the marker so the retry has to signal readiness independently.
    shim.write_text(
        "#!/bin/sh\n"
        f'if [ "$1" = -c ] && [ "$3" = {timeout} ]; then\n'
        "    remaining=200\n"
        '    while [ ! -f "$WATCHDOG_READY" ] && [ "$remaining" -gt 0 ]; do\n'
        "        sleep 0.1\n"
        "        remaining=$((remaining - 1))\n"
        "    done\n"
        '    if [ ! -f "$WATCHDOG_READY" ]; then\n'
        '        : > "$WATCHDOG_READY.expired"\n'
        '        kill -TERM "-$4"\n'
        "        exit 1\n"
        "    fi\n"
        '    rm -f "$WATCHDOG_READY"\n'
        "fi\n"
        f'exec "{python}" "$@"\n'
    )
    shim.chmod(0o755)
    monkeypatch.setenv("WATCHDOG_READY", str(tmp_path / "ready"))
    monkeypatch.setenv("PATH", f"{tmp_path}{os.pathsep}{os.environ['PATH']}")
    yield timeout
    # The wrapper discards watchdog stderr and exit status.
    if (tmp_path / "ready.expired").exists():
        pytest.fail("watchdog timed out waiting for command readiness after 200 polls")
