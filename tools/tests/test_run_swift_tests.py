from __future__ import annotations

import os
import shutil
import signal
import subprocess
import sys
import time
from pathlib import Path

import pytest

SCRIPT = Path(__file__).resolve().parents[1] / "run_swift_tests.sh"
TIMEOUT_SCRIPT = SCRIPT.with_name("run_with_timeout.sh")
PURGE_SCRIPT = SCRIPT.with_name("purge_test_tmux.sh")


def test_pinned_helper_cannot_escape_test_socket_directory(tmp_path: Path) -> None:
    if shutil.which("tmux") is None:
        pytest.skip("tmux is unavailable")
    helper = tmp_path / "kwt"
    helper.write_text(
        "#!/bin/sh\nset -eu\n"
        'printf "%s\\n" "$TMUX_TMPDIR"\n'
        'tmux -f /dev/null -L kwt new-session -d -s fixture "sleep 60"\n'
        "unset TMUX_TMPDIR\n"
        # Only query after stripping the override: a broken shim must not
        # create a session outside the test directory while failing this test.
        'exec tmux -L kwt display-message -p "#{socket_path}"\n'
    )
    helper.chmod(0o700)
    result = subprocess.run(
        ["sh", str(SCRIPT), "sh", "-c", 'exec "$GHOSTHUB_KWT_CONTRACT_BINARY"'],
        env={
            **os.environ,
            "GHOSTHUB_RUN_PINNED_KWT_CONTRACT_TESTS": "1",
            "GHOSTHUB_KWT_CONTRACT_BINARY": str(helper),
        },
        capture_output=True,
        text=True,
        timeout=30,
        check=True,
    )
    root, socket = map(Path, result.stdout.splitlines())
    assert socket.resolve().is_relative_to(root.resolve())
    assert not root.exists()


@pytest.mark.parametrize(
    "ignores_term",
    [False, True],
    ids=["handles-term", "ignores-term"],
)
def test_terminating_wrapper_stops_group_before_cleanup(
    tmp_path: Path,
    ignores_term: bool,
) -> None:
    child_pid_file = tmp_path / "child.pid"
    grandchild_pid_file = tmp_path / "grandchild.pid"
    tmux_dir_file = tmp_path / "tmux-dir"
    signal_marker = tmp_path / "signal-marker"
    command = tmp_path / "command.sh"
    if ignores_term:
        term_trap = "trap '' TERM\n"
    else:
        term_trap = (
            "trap 'if [ -d \"$TMUX_TMPDIR\" ]; then "
            f'echo present > "{signal_marker}"; '
            "else "
            f'echo missing > "{signal_marker}"; '
            "fi; wait \"$grandchild\" 2>/dev/null || true; exit 0' TERM\n"
        )
    command.write_text(
        "#!/bin/sh\n"
        f'echo $$ > "{child_pid_file}"\n'
        f'echo "$TMUX_TMPDIR" > "{tmux_dir_file}"\n'
        f"{term_trap}"
        "sleep 30 &\n"
        "grandchild=$!\n"
        f'echo "$grandchild" > "{grandchild_pid_file}"\n'
        "wait \"$grandchild\"\n"
    )
    command.chmod(0o755)

    wrapper = subprocess.Popen(
        ["sh", str(SCRIPT), str(command)],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        env={**os.environ, "GHOSTHUB_TEST_STOP_GRACE": "2"},
    )
    required_files = [
        child_pid_file,
        grandchild_pid_file,
        tmux_dir_file,
    ]
    deadline = time.monotonic() + 10
    while (
        not all(path.exists() for path in required_files)
        and time.monotonic() < deadline
    ):
        time.sleep(0.05)
    if not all(path.exists() for path in required_files):
        wrapper.kill()
        wrapper.wait(timeout=10)
        pytest.fail("test command did not start")

    child_pids = [
        int(child_pid_file.read_text().strip()),
        int(grandchild_pid_file.read_text().strip()),
    ]
    tmux_dir = Path(tmux_dir_file.read_text().strip())

    wrapper.terminate()
    assert wrapper.wait(timeout=12) == 143

    deadline = time.monotonic() + 5
    alive = child_pids
    while alive and time.monotonic() < deadline:
        alive = []
        for pid in child_pids:
            try:
                os.kill(pid, 0)
            except ProcessLookupError:
                continue
            alive.append(pid)
        if alive:
            time.sleep(0.05)

    assert not alive, "test process group survived wrapper termination"
    if not ignores_term:
        assert signal_marker.read_text().strip() == "present"
    assert not tmux_dir.exists()


def test_forwarded_interrupt_keeps_its_grace(tmp_path: Path) -> None:
    child_pid_file = tmp_path / "child.pid"
    term_file = tmp_path / "term-received"
    done_file = tmp_path / "int-done"
    command = tmp_path / "graceful_int.py"
    command.write_text(
        "import os\n"
        "from pathlib import Path\n"
        "import signal\n"
        "import time\n"
        f"child_pid_file = Path({str(child_pid_file)!r})\n"
        f"term_file = Path({str(term_file)!r})\n"
        f"done_file = Path({str(done_file)!r})\n"
        "def handle_term(signum, frame):\n"
        "    term_file.write_text('term')\n"
        "    raise SystemExit(1)\n"
        "def handle_int(signum, frame):\n"
        "    time.sleep(1)\n"
        "    done_file.write_text('done')\n"
        "    raise SystemExit(0)\n"
        "signal.signal(signal.SIGTERM, handle_term)\n"
        "signal.signal(signal.SIGINT, handle_int)\n"
        "child_pid_file.write_text(str(os.getpid()))\n"
        "while True:\n"
        "    signal.pause()\n"
    )

    wrapper = subprocess.Popen(
        ["sh", str(SCRIPT), sys.executable, str(command)],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        env={**os.environ, "GHOSTHUB_TEST_STOP_GRACE": "5"},
    )
    deadline = time.monotonic() + 10
    while not child_pid_file.exists() and time.monotonic() < deadline:
        time.sleep(0.05)
    if not child_pid_file.exists():
        wrapper.kill()
        wrapper.wait(timeout=10)
        pytest.fail("test command did not start")

    # An interrupt handler that needs cleanup time must see only the
    # forwarded INT; piling TERM on top makes second-signal-quits tools
    # abort before their grace elapses.
    wrapper.send_signal(signal.SIGINT)
    assert wrapper.wait(timeout=10) == 130
    assert done_file.exists(), "INT handler was cut short"
    assert not term_file.exists(), "cancelled child received an extra TERM"


def test_cancellation_still_kills_group_without_run_directory(
    tmp_path: Path,
) -> None:
    child_pid_file = tmp_path / "child.pid"
    tmux_dir_file = tmp_path / "tmux-dir"
    command = tmp_path / "ignore-term.sh"
    command.write_text(
        "#!/bin/sh\n"
        "trap '' TERM\n"
        f'echo $$ > "{child_pid_file}"\n'
        f'echo "$TMUX_TMPDIR" > "{tmux_dir_file}"\n'
        "sleep 30\n"
    )
    command.chmod(0o755)

    wrapper = subprocess.Popen(
        ["sh", str(SCRIPT), str(command)],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        env={**os.environ, "GHOSTHUB_TEST_STOP_GRACE": "1"},
    )
    deadline = time.monotonic() + 10
    while (
        not (child_pid_file.exists() and tmux_dir_file.exists())
        and time.monotonic() < deadline
    ):
        time.sleep(0.05)
    if not (child_pid_file.exists() and tmux_dir_file.exists()):
        wrapper.kill()
        wrapper.wait(timeout=10)
        pytest.fail("test command did not start")
    child_pid = int(child_pid_file.read_text().strip())

    # The deadline KILL must not depend on the run directory: an external
    # deletion mid-run previously left the wrapper waiting forever for a
    # marker it could no longer create.
    shutil.rmtree(tmux_dir_file.read_text().strip())
    wrapper.terminate()
    assert wrapper.wait(timeout=10) == 143

    deadline = time.monotonic() + 5
    while time.monotonic() < deadline:
        try:
            os.kill(child_pid, 0)
        except ProcessLookupError:
            return
        time.sleep(0.05)
    os.killpg(child_pid, signal.SIGKILL)
    pytest.fail("test command survived cancellation without its run directory")


@pytest.mark.parametrize(
    "inherited_grace",
    [None, "30"],
    ids=["default-grace", "inherited-grace"],
)
def test_outer_timeout_leaves_inner_wrapper_time_to_cleanup(
    tmp_path: Path,
    watchdog_timeout: str,
    inherited_grace: str | None,
) -> None:
    pid_file = tmp_path / "command-pids"
    tmux_dirs_file = tmp_path / "tmux-dirs"
    command = tmp_path / "ignore-term.sh"
    command.write_text(
        "#!/bin/sh\n"
        "trap '' TERM\n"
        f'echo $$ >> "{pid_file}"\n'
        f'echo "$TMUX_TMPDIR" >> "{tmux_dirs_file}"\n'
        ': > "$WATCHDOG_READY"\n'
        "sleep 30\n"
    )
    command.chmod(0o755)

    # An inherited grace above the watchdog's five-second escalation must
    # not survive into the nested wrapper, or the watchdog reaps the wrapper
    # before it can purge its run directory.
    environment = os.environ.copy()
    if inherited_grace is not None:
        environment["GHOSTHUB_TEST_STOP_GRACE"] = inherited_grace
    result = subprocess.run(
        [
            "sh",
            str(TIMEOUT_SCRIPT),
            watchdog_timeout,
            "sh",
            "-c",
            # Check before the retry sweeps abandoned directories.
            '[ ! -f "$0" ] || [ ! -d "$(cat "$0")" ] || : > "$0.leaked"; exec sh "$@"',
            str(tmux_dirs_file),
            str(SCRIPT),
            str(command),
        ],
        capture_output=True,
        text=True,
        timeout=60,
        env=environment,
    )

    assert result.returncode == 143, result.stderr
    command_pids = [
        int(value) for value in pid_file.read_text().splitlines()
    ]
    tmux_dirs = [
        Path(value) for value in tmux_dirs_file.read_text().splitlines()
    ]
    assert len(command_pids) == 2
    assert len(tmux_dirs) == 2

    alive = []
    for pid in command_pids:
        try:
            os.kill(pid, 0)
        except ProcessLookupError:
            continue
        alive.append(pid)
        try:
            os.killpg(pid, signal.SIGKILL)
        except ProcessLookupError:
            pass

    assert not alive, "nested timeout left a test command running"
    assert not Path(f"{tmux_dirs_file}.leaked").exists(), "first attempt kept its folder"
    assert not any(directory.exists() for directory in tmux_dirs)


def test_cleanup_stops_every_socket_in_private_run_directory(
    tmp_path: Path,
) -> None:
    if shutil.which("tmux") is None:
        pytest.skip("tmux is unavailable")

    server_pid_file = tmp_path / "server.pid"
    command = tmp_path / "start-unexpected-server.sh"
    command.write_text(
        "#!/bin/sh\n"
        'socket="$TMUX_TMPDIR/unexpected-socket"\n'
        'tmux -S "$socket" new-session -d\n'
        f'tmux -S "$socket" display-message -p "#{{pid}}" > "{server_pid_file}"\n'
    )
    command.chmod(0o755)

    result = subprocess.run(
        ["sh", str(SCRIPT), str(command)],
        capture_output=True,
        text=True,
        timeout=10,
    )

    assert result.returncode == 0, result.stderr
    server_pid = int(server_pid_file.read_text().strip())
    deadline = time.monotonic() + 5
    while time.monotonic() < deadline:
        try:
            os.kill(server_pid, 0)
        except ProcessLookupError:
            break
        time.sleep(0.05)
    else:
        os.kill(server_pid, signal.SIGKILL)
        pytest.fail("tmux server on an unexpected test socket survived cleanup")


def test_cancellation_reaps_daemonized_server_without_run_directory(
    tmp_path: Path,
) -> None:
    if shutil.which("tmux") is None:
        pytest.skip("tmux is unavailable")

    server_pid_file = tmp_path / "server.pids"
    tmux_dir_file = tmp_path / "tmux-dir"
    command = tmp_path / "start-server-and-wait.sh"
    command.write_text(
        "#!/bin/sh\n"
        'socket="$TMUX_TMPDIR/orphan-socket"\n'
        'tmux -S "$socket" new-session -d\n'
        f'tmux -S "$socket" display-message -p "#{{pid}}" >> "{server_pid_file}"\n'
        'named_socket="ghosthub-pane-regression-$GHOSTHUB_TEST_TMUX_RUN_ID"\n'
        'tmux -L "$named_socket" new-session -d\n'
        f'tmux -L "$named_socket" display-message -p "#{{pid}}" >> "{server_pid_file}"\n'
        f'echo "$TMUX_TMPDIR" > "{tmux_dir_file}"\n'
        "sleep 30\n"
    )
    command.chmod(0o755)

    wrapper = subprocess.Popen(
        ["sh", str(SCRIPT), str(command)],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        env={**os.environ, "GHOSTHUB_TEST_STOP_GRACE": "1"},
    )
    deadline = time.monotonic() + 10
    while (
        not (server_pid_file.exists() and tmux_dir_file.exists())
        and time.monotonic() < deadline
    ):
        time.sleep(0.05)
    if not (server_pid_file.exists() and tmux_dir_file.exists()):
        wrapper.kill()
        wrapper.wait(timeout=10)
        pytest.fail("tmux server did not start")
    server_pids = [
        int(value) for value in server_pid_file.read_text().splitlines()
    ]
    assert len(server_pids) == 2

    # The server daemonized outside the test process group, so once its run
    # directory is gone only identity-based process cleanup can reach it.
    shutil.rmtree(tmux_dir_file.read_text().strip())
    wrapper.terminate()
    assert wrapper.wait(timeout=10) == 143

    deadline = time.monotonic() + 5
    survivors = server_pids
    while survivors and time.monotonic() < deadline:
        survivors = []
        for server_pid in server_pids:
            try:
                os.kill(server_pid, 0)
            except ProcessLookupError:
                continue
            survivors.append(server_pid)
        if survivors:
            time.sleep(0.05)
    for server_pid in survivors:
        os.kill(server_pid, signal.SIGKILL)
    assert not survivors, "daemonized tmux servers survived run-directory removal"


def test_default_purge_skips_active_run_directories() -> None:
    test_root = Path(f"/tmp/ghosthub-{os.getuid()}/tmux-tests")
    test_root.parent.mkdir(mode=0o700, exist_ok=True)
    test_root.mkdir(mode=0o700, exist_ok=True)

    dead_pid = None
    for _ in range(5):
        probe = subprocess.Popen(["true"])
        probe.wait(timeout=10)
        try:
            os.kill(probe.pid, 0)
        except ProcessLookupError:
            dead_pid = probe.pid
            break
    if dead_pid is None:
        pytest.skip("could not obtain a dead PID")

    live_dir = test_root / f"run.{os.getpid()}.aaaaaa"
    dead_dir = test_root / f"run.{dead_pid}.bbbbbb"
    try:
        live_dir.mkdir(mode=0o700)
        dead_dir.mkdir(mode=0o700)

        result = subprocess.run(
            ["sh", str(PURGE_SCRIPT)],
            capture_output=True,
            text=True,
            timeout=15,
        )

        assert result.returncode == 0, result.stderr
        assert live_dir.exists(), "purge removed an active run directory"
        assert not dead_dir.exists(), "purge kept a dead run directory"
    finally:
        for directory in (live_dir, dead_dir):
            shutil.rmtree(directory, ignore_errors=True)


def test_cleanup_bounds_stalled_tmux_clients(tmp_path: Path) -> None:
    fake_bin = tmp_path / "bin"
    fake_bin.mkdir()
    fake_pid_file = tmp_path / "fake-tmux.pids"
    fake_tmux = fake_bin / "tmux"
    fake_tmux.write_text(
        "#!/bin/sh\n"
        f'echo $$ >> "{fake_pid_file}"\n'
        "trap '' TERM\n"
        "sleep 30\n"
    )
    fake_tmux.chmod(0o755)

    socket_writer = tmp_path / "write-socket.py"
    socket_writer.write_text(
        "import socket\n"
        "import sys\n"
        "sock = socket.socket(socket.AF_UNIX)\n"
        "sock.bind(sys.argv[1])\n"
        "sock.close()\n"
    )
    tmux_dir_file = tmp_path / "tmux-dir"
    cleanup_start = tmp_path / "cleanup-start"
    # Six sockets so a serialized one-second-per-socket shutdown would blow
    # the five-second bound; the shared deadline finishes in about a second.
    command = tmp_path / "create-sockets.sh"
    command.write_text(
        "#!/bin/sh\n"
        f'echo "$TMUX_TMPDIR" > "{tmux_dir_file}"\n'
        "for name in a b c d e f; do\n"
        f'    "{sys.executable}" "{socket_writer}" '
        '"$TMUX_TMPDIR/stalled-$name"\n'
        "done\n"
        f'exec "{sys.executable}" -c \'import time; print(time.monotonic())\' > "{cleanup_start}"\n'
    )
    command.chmod(0o755)
    environment = os.environ.copy()
    environment["PATH"] = f"{fake_bin}{os.pathsep}{environment['PATH']}"

    result = subprocess.run(
        ["sh", str(SCRIPT), str(command)],
        capture_output=True,
        text=True,
        timeout=60,
        env=environment,
    )
    cleanup_end = time.monotonic()

    assert result.returncode == 0, result.stderr
    fake_pids = [
        int(value) for value in fake_pid_file.read_text().split()
    ]
    assert len(fake_pids) == 6
    survivors = []
    for fake_pid in fake_pids:
        try:
            os.kill(fake_pid, 0)
        except ProcessLookupError:
            continue
        survivors.append(fake_pid)
        os.killpg(fake_pid, signal.SIGKILL)
    assert not survivors, "stalled tmux clients survived the shared deadline"
    assert not Path(tmux_dir_file.read_text().strip()).exists()
    assert cleanup_end - float(cleanup_start.read_text()) < 5
