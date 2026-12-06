from __future__ import annotations

import json
import os
import shutil
import stat
import subprocess
import time
from pathlib import Path

import pytest


@pytest.fixture(autouse=True)
def isolate_git(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    for key in os.environ:
        if key.startswith("GIT_"):
            monkeypatch.delenv(key)
    config = tmp_path / "gitconfig"
    config.write_text("")
    monkeypatch.setenv("GIT_CONFIG_GLOBAL", str(config))
    monkeypatch.setenv("GIT_CONFIG_NOSYSTEM", "1")


def bootstrap_fixture(tmp_path: Path) -> tuple[Path, str, str, Path]:
    repository = tmp_path / "repository"
    repository.mkdir()
    subprocess.run(["git", "init", "-q", repository], check=True)
    subprocess.run(
        ["git", "-C", repository, "config", "user.email", "test@example.com"],
        check=True,
    )
    subprocess.run(
        ["git", "-C", repository, "config", "user.name", "Test"],
        check=True,
    )
    main = repository / "cmd" / "kwt" / "main.go"
    main.parent.mkdir(parents=True)
    main.write_text("package main\nfunc main() {}\n")
    subprocess.run(["git", "-C", repository, "add", "."], check=True)
    subprocess.run(
        ["git", "-C", repository, "commit", "-qm", "fixture"],
        check=True,
    )
    revision = subprocess.run(
        ["git", "-C", repository, "rev-parse", "HEAD"],
        check=True,
        capture_output=True,
        text=True,
    ).stdout.strip()
    main.write_text("package main\nfunc main() { println(\"second\") }\n")
    subprocess.run(["git", "-C", repository, "add", "."], check=True)
    subprocess.run(
        ["git", "-C", repository, "commit", "-qm", "second fixture"],
        check=True,
    )
    second_revision = subprocess.run(
        ["git", "-C", repository, "rev-parse", "HEAD"],
        check=True,
        capture_output=True,
        text=True,
    ).stdout.strip()

    fake_bin = tmp_path / "bin"
    fake_bin.mkdir()
    fake_go = fake_bin / "go"
    fake_go.write_text(
        """#!/bin/sh
set -eu
if [ "$*" = "mod download" ]; then
  exit 0
fi
if [ "$#" -eq 2 ] && [ "$1" = "env" ]; then
  case "$2" in
    GOOS) printf 'darwin\\n' ;;
    GOARCH) printf 'arm64\\n' ;;
    *) exit 1 ;;
  esac
  exit 0
fi
if [ "$#" -eq 3 ] && [ "$1" = "version" ] && [ "$2" = "-m" ]; then
  printf '%s: go1.test\\n' "$3"
  printf '\\tbuild\\tGOOS=darwin\\n'
  printf '\\tbuild\\tGOARCH=arm64\\n'
  exit 0
fi
output=
version=
commit=
revision_time=
while [ "$#" -gt 0 ]; do
  case "$1" in
    -ldflags)
      for value in $2; do
        case "$value" in
          go.kenn.io/kwt/internal/cmd.version=*) version="${value#*=}" ;;
          go.kenn.io/kwt/internal/cmd.commit=*) commit="${value#*=}" ;;
          go.kenn.io/kwt/internal/cmd.revisionTime=*)
            revision_time="${value#*=}"
            ;;
        esac
      done
      shift 2
      ;;
    -o)
      output="$2"
      shift 2
      ;;
    *)
      shift
      ;;
  esac
done
case "${FAKE_KWT_IDENTITY_OMISSION:-}" in
  version) version=dev ;;
  revision) commit=none ;;
  revision_time) revision_time= ;;
esac
cat >"$output" <<EOF
#!/bin/sh
case "\\$*" in
  "--version")
    printf 'kwt version %s\\n' "$version"
    ;;
  "daemon start"|"daemon stop")
    exit 0
    ;;
  "daemon status --json")
    printf '%s\\n' '{"service":"kwt","state":"ready","home":"/tmp/fake-kwt","endpoint":"127.0.0.1:1","pid":1,"version":"$version","revision":"$commit","revision_time":"$revision_time","schema_major":1,"schema_version":"1.6.0","capabilities":[],"started_at":"2026-08-13T18:42:17Z","uptime_seconds":0,"active_work":0,"active_leases":0}'
    ;;
  *)
    exit 2
    ;;
esac
EOF
chmod +x "$output"
"""
    )
    fake_go.chmod(fake_go.stat().st_mode | stat.S_IXUSR)
    return repository, revision, second_revision, fake_bin


@pytest.mark.parametrize(
    "download_failures,build_fails", [(2, False), (3, False), (0, True)]
)
def test_dependency_download_retries_are_bounded(
    tmp_path: Path, download_failures: int, build_fails: bool
) -> None:
    repository, revision, _, fake_bin = bootstrap_fixture(tmp_path)
    fake_go = fake_bin / "go"
    successful_go = fake_bin / "successful-go"
    fake_go.rename(successful_go)
    calls = tmp_path / "go-calls"
    fake_go.write_text(
        """#!/bin/sh
set -eu
printf '%s\\n' "$1" >> "$GO_CALLS"
if [ "$*" = "mod download" ]; then
  attempts=$(grep -c '^mod$' "$GO_CALLS")
  if [ "$attempts" -le "$DOWNLOAD_FAILURES" ]; then
    echo 'dependency download: stream error: INTERNAL_ERROR; received from peer' >&2
    exit 1
  fi
elif [ "$1" = "build" ] && [ "$BUILD_FAILS" = 1 ]; then
  echo 'compiler error' >&2
  exit 1
fi
exec "$(dirname "$0")/successful-go" "$@"
"""
    )
    fake_go.chmod(0o755)
    output = tmp_path / "output" / "kwt"
    result = subprocess.run(
        [
            "bash",
            "tools/build_pinned_kwt.sh",
            str(repository),
            revision,
            str(tmp_path / "source"),
            str(output),
        ],
        cwd=Path(__file__).parents[2],
        env={
            **os.environ,
            "PATH": f"{fake_bin}:{os.environ['PATH']}",
            "GO_CALLS": str(calls),
            "DOWNLOAD_FAILURES": str(download_failures),
            "BUILD_FAILS": str(int(build_fails)),
        },
        capture_output=True,
        text=True,
        timeout=30,
    )
    commands = calls.read_text().splitlines()
    assert commands.count("mod") == min(download_failures + 1, 3)
    assert commands.count("build") == int(download_failures < 3)
    succeeds = download_failures < 3 and not build_fails
    assert (result.returncode == 0) == succeeds, result.stderr
    assert Path(f"{output}.revision").exists() == succeeds


@pytest.mark.parametrize("clone_failures", [2, 3])
def test_source_clone_retries_are_bounded_and_disable_terminal_prompts(
    tmp_path: Path, clone_failures: int
) -> None:
    repository, revision, _, fake_bin = bootstrap_fixture(tmp_path)
    real_git = shutil.which("git")
    assert real_git is not None

    calls = tmp_path / "git-calls"
    prompt_values = tmp_path / "git-terminal-prompts"
    fake_git = fake_bin / "git"
    fake_git.write_text(
        f"""#!/bin/sh
set -eu
if [ "$#" -ge 1 ] && [ "$1" = "clone" ]; then
  printf '%s\\n' "${{GIT_TERMINAL_PROMPT:-unset}}" >> "$GIT_PROMPT_VALUES"
  printf 'clone\\n' >> "$GIT_CALLS"
  attempts=$(grep -c '^clone$' "$GIT_CALLS")
  if [ "$attempts" -le "$CLONE_FAILURES" ]; then
    # Simulate a partial staging directory before failing to ensure cleanup
    # runs before the next attempt.
    eval "dest=\\$$#"
    : > "$dest/partial"
    echo "fatal: could not read Username for 'https://github.com': terminal prompts disabled" >&2
    exit 128
  fi
fi
exec "{real_git}" "$@"
"""
    )
    fake_git.chmod(0o755)

    source = tmp_path / "source"
    output = tmp_path / "output" / "kwt"
    result = subprocess.run(
        [
            "bash",
            "tools/build_pinned_kwt.sh",
            str(repository),
            revision,
            str(source),
            str(output),
        ],
        cwd=Path(__file__).parents[2],
        env={
            **os.environ,
            "PATH": f"{fake_bin}:{os.environ['PATH']}",
            "GIT_CALLS": str(calls),
            "GIT_PROMPT_VALUES": str(prompt_values),
            "CLONE_FAILURES": str(clone_failures),
        },
        capture_output=True,
        text=True,
        timeout=30,
    )

    expected_attempts = min(clone_failures + 1, 3)
    assert calls.read_text().splitlines() == ["clone"] * expected_attempts
    assert prompt_values.read_text().splitlines() == ["0"] * expected_attempts
    assert list(tmp_path.glob("source.tmp.*")) == []
    if clone_failures < 3:
        assert result.returncode == 0, result.stderr
        assert (
            subprocess.run(
                ["git", "-C", source, "rev-parse", "HEAD"],
                check=True,
                capture_output=True,
                text=True,
            ).stdout.strip()
            == revision
        )
        assert Path(f"{output}.revision").exists()
    else:
        assert result.returncode == 128
        assert not source.exists()
        assert not output.exists()
        assert not Path(f"{output}.revision").exists()


@pytest.mark.parametrize("fetch_failures", [2, 3])
def test_existing_checkout_fetch_retries_are_bounded(
    tmp_path: Path, fetch_failures: int
) -> None:
    repository, revision, second_revision, fake_bin = bootstrap_fixture(tmp_path)
    real_git = shutil.which("git")
    assert real_git is not None

    source = tmp_path / "source"
    output = tmp_path / "output" / "kwt"
    initial = subprocess.run(
        [
            "bash",
            "tools/build_pinned_kwt.sh",
            str(repository),
            revision,
            str(source),
            str(output),
        ],
        cwd=Path(__file__).parents[2],
        env={**os.environ, "PATH": f"{fake_bin}:{os.environ['PATH']}"},
        capture_output=True,
        text=True,
        timeout=30,
    )
    assert initial.returncode == 0, initial.stderr

    calls = tmp_path / "git-fetch-calls"
    fake_git = fake_bin / "git"
    fake_git.write_text(
        f"""#!/bin/sh
set -eu
if [ "$#" -ge 3 ] && [ "$1" = "-C" ] && [ "$3" = "fetch" ]; then
  if [ "${{GIT_TERMINAL_PROMPT:-}}" != "0" ]; then
    echo "expected GIT_TERMINAL_PROMPT=0" >&2
    exit 99
  fi
  printf 'fetch\\n' >> "$GIT_FETCH_CALLS"
  attempts=$(grep -c '^fetch$' "$GIT_FETCH_CALLS")
  if [ "$attempts" -le "$FETCH_FAILURES" ]; then
    echo "fatal: expected flush after ref listing" >&2
    exit 128
  fi
fi
exec "{real_git}" "$@"
"""
    )
    fake_git.chmod(0o755)

    result = subprocess.run(
        [
            "bash",
            "tools/build_pinned_kwt.sh",
            str(repository),
            second_revision,
            str(source),
            str(output),
        ],
        cwd=Path(__file__).parents[2],
        env={
            **os.environ,
            "PATH": f"{fake_bin}:{os.environ['PATH']}",
            "GIT_FETCH_CALLS": str(calls),
            "FETCH_FAILURES": str(fetch_failures),
        },
        capture_output=True,
        text=True,
        timeout=30,
    )

    expected_attempts = min(fetch_failures + 1, 3)
    assert calls.read_text().splitlines() == ["fetch"] * expected_attempts
    actual_head = subprocess.run(
        ["git", "-C", source, "rev-parse", "HEAD"],
        check=True,
        capture_output=True,
        text=True,
    ).stdout.strip()
    if fetch_failures < 3:
        assert result.returncode == 0, result.stderr
        assert actual_head == second_revision
    else:
        assert result.returncode == 128
        assert actual_head == revision


def test_failed_initial_clone_does_not_block_retry(tmp_path: Path) -> None:
    repository, revision, _, fake_bin = bootstrap_fixture(tmp_path)

    source = tmp_path / "source"
    output = tmp_path / "output" / "kwt"
    failed_result = subprocess.run(
        [
            "bash",
            "tools/build_pinned_kwt.sh",
            str(repository),
            "missing-revision",
            str(source),
            str(output),
        ],
        cwd=Path(__file__).parents[2],
        env={**os.environ, "PATH": f"{fake_bin}:{os.environ['PATH']}"},
        capture_output=True,
        text=True,
    )

    assert failed_result.returncode != 0
    assert not source.exists()

    result = subprocess.run(
        [
            "bash",
            "tools/build_pinned_kwt.sh",
            str(repository),
            revision,
            str(source),
            str(output),
        ],
        cwd=Path(__file__).parents[2],
        env={**os.environ, "PATH": f"{fake_bin}:{os.environ['PATH']}"},
        capture_output=True,
        text=True,
    )

    assert result.returncode == 0, result.stderr
    assert "cmd/kwt/main.go" in subprocess.run(
        ["git", "-C", source, "ls-files"],
        check=True,
        capture_output=True,
        text=True,
    ).stdout.splitlines()
    assert (
        subprocess.run(
            ["git", "-C", source, "status", "--porcelain"],
            check=True,
            capture_output=True,
            text=True,
        ).stdout
        == ""
    )
    assert output.read_text().startswith("#!/bin/sh")


def test_concurrent_initial_bootstraps_serialize_publication(
    tmp_path: Path,
) -> None:
    repository, revision, second_revision, fake_bin = bootstrap_fixture(tmp_path)
    real_git = shutil.which("git")
    assert real_git is not None

    checkout_ready = tmp_path / "checkout-ready"
    checkout_release = tmp_path / "checkout-release"
    checkout_claim = tmp_path / "checkout-claim"
    fake_git = fake_bin / "git"
    fake_git.write_text(
        f"""#!/bin/sh
set -eu
"{real_git}" "$@"
if [ "$#" -ge 3 ] && [ "$1" = "-C" ] && [ "$3" = "checkout" ]; then
  if mkdir "$CHECKOUT_CLAIM" 2>/dev/null; then
    : >"$CHECKOUT_READY"
    while [ ! -e "$CHECKOUT_RELEASE" ]; do
      sleep 0.01
    done
  fi
fi
"""
    )
    fake_git.chmod(fake_git.stat().st_mode | stat.S_IXUSR)

    source = tmp_path / "concurrent-source"
    output = tmp_path / "concurrent-output" / "kwt"
    environment = {
        **os.environ,
        "PATH": f"{fake_bin}:{os.environ['PATH']}",
        "CHECKOUT_CLAIM": str(checkout_claim),
        "CHECKOUT_READY": str(checkout_ready),
        "CHECKOUT_RELEASE": str(checkout_release),
    }
    command = [
        "bash",
        "tools/build_pinned_kwt.sh",
        str(repository),
        revision,
        str(source),
        str(output),
    ]
    first = subprocess.Popen(
        command,
        cwd=Path(__file__).parents[2],
        env=environment,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    deadline = time.monotonic() + 10
    while not checkout_ready.exists() and time.monotonic() < deadline:
        time.sleep(0.01)
    assert checkout_ready.exists()

    command[3] = second_revision
    second = subprocess.Popen(
        command,
        cwd=Path(__file__).parents[2],
        env=environment,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    time.sleep(0.1)
    assert second.poll() is None

    checkout_release.touch()
    first_stdout, first_stderr = first.communicate(timeout=10)
    second_stdout, second_stderr = second.communicate(timeout=10)

    assert first.returncode == 0, first_stdout + first_stderr
    assert second.returncode == 0, second_stdout + second_stderr
    assert (
        subprocess.run(
            ["git", "-C", source, "rev-parse", "HEAD"],
            check=True,
            capture_output=True,
            text=True,
        ).stdout.strip()
        == second_revision
    )
    assert (
        subprocess.run(
            ["git", "-C", source, "status", "--porcelain"],
            check=True,
            capture_output=True,
            text=True,
        ).stdout
        == ""
    )
    assert second_revision in subprocess.run(
        [output, "--version"],
        check=True,
        capture_output=True,
        text=True,
    ).stdout


def test_reuses_source_checkout_for_multiple_outputs(tmp_path: Path) -> None:
    repository, revision, _, fake_bin = bootstrap_fixture(tmp_path)
    real_git = shutil.which("git")
    assert real_git is not None

    fetch_log = tmp_path / "fetches"
    fake_git = fake_bin / "git"
    fake_git.write_text(
        f"""#!/bin/sh
set -eu
for argument in "$@"; do
  if [ "$argument" = "fetch" ]; then
    printf 'fetch\\n' >>"$GIT_FETCH_LOG"
  fi
done
exec "{real_git}" "$@"
"""
    )
    fake_git.chmod(fake_git.stat().st_mode | stat.S_IXUSR)

    source = tmp_path / "source"
    environment = {
        **os.environ,
        "PATH": f"{fake_bin}:{os.environ['PATH']}",
        "GIT_FETCH_LOG": str(fetch_log),
    }
    for output_name in ("local-kwt", "variant-kwt"):
        result = subprocess.run(
            [
                "bash",
                "tools/build_pinned_kwt.sh",
                str(repository),
                revision,
                str(source),
                str(tmp_path / output_name),
            ],
            cwd=Path(__file__).parents[2],
            env=environment,
            capture_output=True,
            text=True,
        )
        assert result.returncode == 0, result.stderr

    assert fetch_log.read_text().splitlines() == ["fetch"]


@pytest.mark.parametrize("stamp_suffix", ["", " identity=4", " identity=4 go=1.27.2"])
def test_rebuilds_helper_from_stale_build_stamp(
    tmp_path: Path, stamp_suffix: str
) -> None:
    repository, revision, _, fake_bin = bootstrap_fixture(tmp_path)
    output = tmp_path / "output" / "kwt"
    output.parent.mkdir()
    stale_helper = (
        "#!/bin/sh\n"
        f"printf 'kwt version {revision}\\n'\n"
        "# missing daemon build identity\n"
    )
    output.write_text(stale_helper)
    output.chmod(output.stat().st_mode | stat.S_IXUSR)
    output.with_suffix(".revision").write_text(revision + stamp_suffix)

    result = subprocess.run(
        [
            "bash",
            "tools/build_pinned_kwt.sh",
            str(repository),
            revision,
            str(tmp_path / "source"),
            str(output),
        ],
        cwd=Path(__file__).parents[2],
        env={**os.environ, "PATH": f"{fake_bin}:{os.environ['PATH']}"},
        capture_output=True,
        text=True,
    )

    assert result.returncode == 0, result.stderr
    assert output.read_text() != stale_helper


@pytest.mark.parametrize("targeted", [False, True])
@pytest.mark.parametrize("omission", ["version", "revision", "revision_time"])
def test_rejects_helper_without_complete_daemon_identity(
    tmp_path: Path,
    omission: str,
    targeted: bool,
) -> None:
    repository, revision, _, fake_bin = bootstrap_fixture(tmp_path)
    output = tmp_path / "output" / "kwt"
    command = [
        "bash",
        "tools/build_pinned_kwt.sh",
        str(repository),
        revision,
        str(tmp_path / "source"),
        str(output),
    ]
    if targeted:
        command.extend(["darwin", "arm64"])

    result = subprocess.run(
        command,
        cwd=Path(__file__).parents[2],
        env={
            **os.environ,
            "PATH": f"{fake_bin}:{os.environ['PATH']}",
            "FAKE_KWT_IDENTITY_OMISSION": omission,
        },
        capture_output=True,
        text=True,
    )

    assert result.returncode != 0
    assert not output.exists()
    assert not output.with_suffix(".revision").exists()


def identity_fixture(
    tmp_path: Path,
    *,
    omit_linux_revision_time: bool = False,
) -> tuple[Path, str]:
    repository = tmp_path / "repository"
    repository.mkdir()
    subprocess.run(["git", "init", "-q", repository], check=True)
    subprocess.run(
        ["git", "-C", repository, "config", "user.email", "test@example.com"],
        check=True,
    )
    subprocess.run(
        ["git", "-C", repository, "config", "user.name", "Test"],
        check=True,
    )
    (repository / "go.mod").write_text("module go.kenn.io/kwt\n\ngo 1.25\n")
    command = repository / "internal" / "cmd" / "root.go"
    command.parent.mkdir(parents=True)
    command.write_text(
        """package cmd

import \"encoding/json\"
import \"os\"

var version = \"dev\"
var commit = \"none\"

func Execute() {
    _ = json.NewEncoder(os.Stdout).Encode(map[string]string{
        \"version\": version,
        \"revision\": commit,
        \"revision_time\": revisionTime,
    })
}
"""
    )
    if omit_linux_revision_time:
        (command.parent / "revision_time_default.go").write_text(
            """//go:build !linux

package cmd

var revisionTime = ""
"""
        )
        (command.parent / "revision_time_linux.go").write_text(
            """//go:build linux

package cmd

const revisionTime = ""
"""
        )
    else:
        (command.parent / "revision_time.go").write_text(
            """package cmd

var revisionTime = ""
"""
        )
    main = repository / "cmd" / "kwt" / "main.go"
    main.parent.mkdir(parents=True)
    main.write_text(
        """package main

import \"go.kenn.io/kwt/internal/cmd\"

func main() { cmd.Execute() }
"""
    )
    subprocess.run(["git", "-C", repository, "add", "."], check=True)
    commit_environment = {
        **os.environ,
        "GIT_AUTHOR_DATE": "2026-08-13T18:42:17Z",
        "GIT_COMMITTER_DATE": "2026-08-13T18:42:17Z",
    }
    subprocess.run(
        ["git", "-C", repository, "commit", "-qm", "fixture"],
        check=True,
        env=commit_environment,
    )
    revision = subprocess.run(
        ["git", "-C", repository, "rev-parse", "HEAD"],
        check=True,
        capture_output=True,
        text=True,
    ).stdout.strip()
    return repository, revision


def test_stamps_pinned_source_identity_for_daemon_replacement(
    tmp_path: Path,
) -> None:
    repository, revision = identity_fixture(tmp_path)
    output = tmp_path / "output" / "kwt"

    result = subprocess.run(
        [
            "bash",
            "tools/build_pinned_kwt.sh",
            str(repository),
            revision,
            str(tmp_path / "source"),
            str(output),
        ],
        cwd=Path(__file__).parents[2],
        env={**os.environ, "GOTOOLCHAIN": "local"},
        capture_output=True,
        text=True,
    )

    assert result.returncode == 0, result.stderr
    metadata = subprocess.run(
        ["go", "version", "-m", output], check=True, capture_output=True, text=True
    ).stdout
    compiler = (Path(__file__).parents[2] / "KWT_GO_VERSION").read_text().strip()
    assert metadata.splitlines()[0].endswith(f": go{compiler}")
    identity = json.loads(
        subprocess.run(
            [output, "--version"],
            check=True,
            capture_output=True,
            text=True,
        ).stdout
    )
    assert identity == {
        "version": revision,
        "revision": revision,
        "revision_time": "2026-08-13T18:42:17Z",
    }


def test_rejects_target_that_omits_an_identity_symbol(tmp_path: Path) -> None:
    repository, revision = identity_fixture(
        tmp_path,
        omit_linux_revision_time=True,
    )
    output = tmp_path / "output" / "kwt"

    result = subprocess.run(
        [
            "bash",
            "tools/build_pinned_kwt.sh",
            str(repository),
            revision,
            str(tmp_path / "source"),
            str(output),
            "linux",
            "arm64",
        ],
        cwd=Path(__file__).parents[2],
        capture_output=True,
        text=True,
    )

    assert result.returncode != 0
    assert not output.exists()
    assert not output.with_suffix(".revision").exists()
