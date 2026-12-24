import shutil
import subprocess
from pathlib import Path

import pytest
import yaml


@pytest.mark.skipif(not shutil.which("pwsh"), reason="requires PowerShell")
def test_windows_kwt_cache_miss_rebuilds_existing_variants(tmp_path: Path) -> None:
    root = Path(__file__).resolve().parents[2]
    workflow = yaml.safe_load((root / ".github/workflows/rust-port.yml").read_text())
    steps = workflow["jobs"]["build-and-test"]["steps"]
    command = next(step["run"] for step in steps if "build_rust_kwt.ps1" in step.get("run", ""))
    (tmp_path / "rust").mkdir()
    (tmp_path / "tools").mkdir()
    shutil.copy(root / "tools/build_rust_kwt.ps1", tmp_path / "tools")
    shutil.copy(root / "KWT_REVISION", tmp_path)
    (tmp_path / ".build/kwt/variants").mkdir(parents=True)

    # Old variants still pass revision and architecture checks after a Go upgrade.
    # Stop at the first source checkout instead of fetching and compiling KWT.
    result = subprocess.run(
        ["pwsh", "-NoProfile", "-Command", """
        function uv { $global:LASTEXITCODE = 0 }
        function git { Write-Output 'checkout started'; exit 0 }
        """ + command],
        cwd=tmp_path / "rust",
        capture_output=True,
        text=True,
        check=True,
    )
    assert "checkout started" in result.stdout
