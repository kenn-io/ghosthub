from __future__ import annotations

import contextlib
import hashlib
import json
import os
import plistlib
import pwd
import selectors
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
from collections.abc import Iterator
from pathlib import Path

import pytest

ROOT = Path(__file__).parents[2]
DEMO = ROOT / "website" / "demo"
WEBSITE_ASSET_NAMES = (
    "hero.png",
    "hero-tmux.png",
    "hero-t3.png",
    "guide-sessions.png",
    "guide-herdr-core.png",
    "guide-rex.png",
    "guide-rust-remote-zellij-kill.png",
    "guide-rust-remote-project.png",
    "guide-rust-remove-project.png",
    "guide-rust-project-retry.png",
    "guide-rust-project-kill.png",
    "guide-rust-kwt-socket.png",
    "guide-rust-remote-directory.png",
    "guide-rust-appearance.png",
    "guide-rust-sidebar.png",
    "guide-rust-session-rename.png",
    "guide-rust-session-patterns.png",
    "guide-rust-agent-attention.png",
    "guide-rust-agent-hooks.png",
    "guide-rust-keyboard.png",
    "guide-rust-command-palette.png",
    "guide-rust-rex.png",
    "guide-rust-selection.png",
    "guide-rust-hyperlinks.png",
    "guide-rust-terminal-settings.png",
    "guide-rust-collapsed-host.png",
    "guide-rust-sidebar-settings.png",
    "guide-rust-session-actions.png",
    "guide-rust-create-worktree.png",
    "guide-rust-remove-worktree.png",
    "guide-rust-force-remove-worktree.png",
    "guide-rust-local-force-remove-worktree.png",
    "guide-rust-remote-pr-import.png",
    "guide-rust-remote-pr-worktree.png",
    "guide-rust-protected-kill.png",
    "guide-rust-remove-protected-worktree.png",
    "guide-rust-ssh-reconnect.png",
    "guide-find.png",
    "guide-session-previews.png",
    "guide-session-activity.png",
    "guide-agent-attention.png",
    "guide-session-restore.png",
    "guide-session-rename.png",
    "guide-welcome.png",
    "guide-agent-hooks.png",
    "guide-hosts.png",
    "guide-keyboard.png",
    "guide-privacy.png",
    "guide-tailscale-import.png",
    "guide-ssh-browser-authentication.png",
    "guide-exe-dev.png",
    "guide-worktree.png",
    "guide-worktree-window-counts.png",
    "guide-worktree-changes.png",
    "guide-worktree-flags.png",
    "guide-project-removal.png",
    "guide-project-recovery.png",
    "guide-directory-browser.png",
    "docs-launch-profiles.png",
    "guide-quick-launch.png",
    "guide-terminal.png",
    "guide-command-center.png",
    "guide-native-tabs.png",
    "guide-window-title.png",
    "guide-t3-code.png",
    "guide-t3-finder.png",
    "guide-t3-appearance.png",
    "guide-rust-t3.png",
)


@pytest.fixture
def tmp_path() -> Iterator[Path]:
    """Keep path-security fixtures below macOS's trusted sticky temp root."""
    with tempfile.TemporaryDirectory(
        prefix="ghosthub-demo-test-",
        dir="/tmp",
    ) as directory:
        yield Path(directory)


def run_bash(script: str, *, env: dict[str, str] | None = None) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        ["bash", "-c", script],
        cwd=ROOT,
        env=env,
        text=True,
        capture_output=True,
        check=False,
    )


@pytest.mark.parametrize("socket_name", ["default", "kwt"])
def test_demo_tmux_restores_its_socket_directory(tmp_path: Path, socket_name: str) -> None:
    (tmp_path / ".ghosthub-demo-scratch").touch()
    (tmp_path / "tmux").mkdir()
    executable = tmp_path / "tmux-bin"
    executable.write_text('#!/bin/sh\nprintf "%s\\n" "$TMUX_TMPDIR" "${TMUX-unset}" "$@"\n')
    executable.chmod(0o700)
    result = subprocess.run(
        [
            "env", "-u", "TMUX_TMPDIR", str(DEMO / "bin" / "tmux"),
            "-L", socket_name, "list-sessions",
        ],
        env={**os.environ, "GHOSTHUB_DEMO_SCRATCH": str(tmp_path), "TMUX": "/outside,1,0"},
        text=True,
        capture_output=True,
        check=True,
    )
    assert result.stdout.splitlines() == [
        str(tmp_path / "tmux"), "unset", "-L", socket_name, "list-sessions",
    ]


@pytest.mark.parametrize(
    "hostname",
    ["build-node.demo.example", "studio-mini.demo.example", "windows-lab.demo.example"],
)
def test_demo_kwt_resolves_tailscale_user(tmp_path: Path, hostname: str) -> None:
    result = subprocess.run(
        [str(DEMO / "bin" / "kwt"), "ssh", "resolve", "--json", "--compression", "yes", hostname],
        env={**os.environ, "GHOSTHUB_DEMO_SCRATCH": str(tmp_path)},
        text=True,
        capture_output=True,
        check=True,
    )
    route = json.loads(result.stdout)
    assert route["projection_policy"] == "kwt.openssh.projection.v2"
    assert route["logical_target"] == {"hostname": hostname}
    assert route["targets"][-1]["effective_target"]["user"] == "demo"


def test_demo_kwt_reports_generation_fenced_worktree_changes(tmp_path: Path) -> None:
    scratch = tmp_path / "demo"
    repository = scratch / "repos" / "ghosthub"
    repository.mkdir(parents=True)
    worktree = scratch / "worktrees" / "ghosthub" / "fix-reconnect-backoff"
    worktree.mkdir(parents=True)
    env = {**os.environ, "GHOSTHUB_DEMO_SCRATCH": str(scratch)}
    helper = DEMO / "bin" / "kwt"

    inventory = subprocess.run(
        [str(helper), "list"],
        cwd=repository,
        env=env,
        text=True,
        capture_output=True,
        check=True,
    )
    records = json.loads(inventory.stdout)
    record = next(item for item in records if item["path"] == str(worktree))
    assert record["tmux_attach_mode"] == "direct"

    result = subprocess.run(
        [
            str(helper),
            "changes",
            str(worktree),
            "--expected-repository",
            record["repository"],
            "--expected-generation",
            record["generation"],
            "--json",
        ],
        env=env,
        text=True,
        capture_output=True,
        check=True,
    )
    changes = json.loads(result.stdout)

    assert changes["worktree"] == {
        "repository": record["repository"],
        "path": str(worktree),
        "generation": record["generation"],
    }
    assert changes["changes"]["summary"] == {
        "modified": 1,
        "added": 1,
        "deleted": 0,
        "untracked": 1,
        "staged": 1,
        "conflicts": 0,
    }
    assert [item["path"] for item in changes["changes"]["files"]] == [
        "README.md",
        "Tests/ReconnectBackoffTests.swift",
        "reconnect-notes.md",
    ]


@pytest.mark.skipif(sys.platform != "darwin", reason="demo scripts target macOS stat")
def test_scratch_guard_rejects_missing_path_under_unsafe_ancestor(tmp_path: Path) -> None:
    unsafe = tmp_path / "unsafe"
    unsafe.mkdir(mode=0o700)
    unsafe.chmod(0o777)
    scratch = unsafe / "not-created-yet"

    result = subprocess.run(
        ["bash", str(DEMO / "stage.sh")],
        cwd=ROOT,
        env={**os.environ, "GHOSTHUB_DEMO_SCRATCH": str(scratch)},
        text=True,
        capture_output=True,
        check=False,
    )

    assert result.returncode != 0
    assert "writable by other users" in result.stderr
    assert not scratch.exists()


@pytest.mark.skipif(sys.platform != "darwin", reason="demo scripts target macOS stat")
def test_scratch_guard_requires_creation_after_allow_missing_check(tmp_path: Path) -> None:
    scratch = tmp_path / "scratch"
    env = {**os.environ, "GUARD": str(DEMO / "scratch-guard.sh"), "SCRATCH": str(scratch)}

    allowed = run_bash(
        'source "$GUARD"; demo_scratch_guard "$SCRATCH" allow-missing', env=env
    )
    required = run_bash('source "$GUARD"; demo_scratch_guard "$SCRATCH"', env=env)

    assert allowed.returncode == 0
    assert required.returncode != 0
    assert "disappeared or was never created" in required.stderr


@pytest.mark.skipif(sys.platform != "darwin", reason="demo scripts target macOS stat")
def test_private_directory_prepare_creates_owner_only_output(tmp_path: Path) -> None:
    output = tmp_path / "screenshots"
    env = {
        **os.environ,
        "GUARD": str(DEMO / "scratch-guard.sh"),
        "OUTPUT": str(output),
    }

    result = run_bash(
        'source "$GUARD"; '
        'demo_private_directory_prepare '
        '"$OUTPUT" "screenshot output" "replace screenshots"',
        env=env,
    )

    assert result.returncode == 0, result.stderr
    assert output.stat().st_mode & 0o777 == 0o700


@pytest.mark.skipif(sys.platform != "darwin", reason="demo scripts target macOS stat")
@pytest.mark.parametrize("unsafe_kind", ["shared", "symlink"])
def test_private_directory_prepare_rejects_unsafe_output(
    tmp_path: Path, unsafe_kind: str
) -> None:
    output = tmp_path / "screenshots"
    if unsafe_kind == "shared":
        output.mkdir(mode=0o700)
        output.chmod(0o755)
    else:
        target = tmp_path / "target"
        target.mkdir(mode=0o700)
        output.symlink_to(target, target_is_directory=True)
    env = {
        **os.environ,
        "GUARD": str(DEMO / "scratch-guard.sh"),
        "OUTPUT": str(output),
    }

    result = run_bash(
        'source "$GUARD"; '
        'demo_private_directory_prepare '
        '"$OUTPUT" "screenshot output" "replace screenshots"',
        env=env,
    )

    assert result.returncode != 0


def test_demo_git_ignores_url_rewrites_and_hooks(tmp_path: Path) -> None:
    repo = tmp_path / "repo"
    repo.mkdir()
    hooks = tmp_path / "hooks"
    hooks.mkdir()
    hook_marker = tmp_path / "hook-ran"
    hook = hooks / "pre-commit"
    hook.write_text(
        "#!/usr/bin/env bash\n"
        'printf hook-ran > "$HOOK_MARKER"\n'
    )
    hook.chmod(0o755)
    global_config = tmp_path / "gitconfig"
    global_config.write_text(
        '[url "file:///private/unpublished"]\n'
        "    insteadOf = https://github.com/kenn-io/\n"
        "[core]\n"
        f"    hooksPath = {hooks}\n"
    )
    public_url = "https://github.com/kenn-io/ghosthub.git"
    env = {
        **os.environ,
        "GIT_CONFIG_GLOBAL": str(global_config),
        "GIT_CONFIG_COUNT": "1",
        "GIT_CONFIG_KEY_0": "core.hooksPath",
        "GIT_CONFIG_VALUE_0": str(hooks),
        "HOOK_MARKER": str(hook_marker),
        "HELPER": str(DEMO / "git.sh"),
        "REPO": str(repo),
        "PUBLIC_URL": public_url,
    }

    result = run_bash(
        'source "$HELPER"; '
        'demo_git -C "$REPO" init -q -b main; '
        'printf fixture > "$REPO/file"; '
        'demo_git -C "$REPO" add file; '
        'demo_git -C "$REPO" -c user.name=demo -c user.email=demo@ghosthub.ai '
        'commit -q -m fixture; '
        'demo_git -C "$REPO" remote add origin "$PUBLIC_URL"; '
        'demo_git -C "$REPO" remote get-url origin',
        env=env,
    )

    assert result.returncode == 0, result.stderr
    assert result.stdout.strip() == public_url
    assert not hook_marker.exists()


def test_demo_ssh_uses_only_scratch_configuration(tmp_path: Path) -> None:
    ssh_dir = tmp_path / "ssh"
    ssh_dir.mkdir()
    config = ssh_dir / "config"
    shutil.copy2(DEMO / "ssh-config", config)
    known_hosts = ssh_dir / "known_hosts"
    known_hosts.touch()

    result = subprocess.run(
        [
            "/usr/bin/ssh",
            "-G",
            "-F",
            str(config),
            "-o",
            f"UserKnownHostsFile={known_hosts}",
            "-o",
            "GlobalKnownHostsFile=/dev/null",
            "-o",
            "StrictHostKeyChecking=yes",
            "-o",
            "ProxyCommand=none",
            "-o",
            "ProxyJump=none",
            "ghosthub-demo-remote",
        ],
        text=True,
        capture_output=True,
        check=False,
    )

    assert result.returncode == 0, result.stderr
    settings = dict(
        line.split(None, maxsplit=1)
        for line in result.stdout.splitlines()
        if len(line.split(None, maxsplit=1)) == 2
    )
    assert settings["hostname"] == "127.0.0.1"
    assert settings["port"] == "2201"
    assert settings["user"] == "demo"
    assert settings["hostkeyalias"] == "ghosthub-demo-remote"
    assert settings["userknownhostsfile"] == str(known_hosts)
    assert settings["globalknownhostsfile"] == "/dev/null"
    assert settings["stricthostkeychecking"] == "true"
    assert settings.get("proxycommand", "none") == "none"
    assert settings.get("proxyjump", "none") == "none"


def test_demo_core_inventory_and_attachment(tmp_path: Path) -> None:
    env = {**os.environ, "GHOSTHUB_DEMO_SCRATCH": str(tmp_path)}
    binary = DEMO / "bin" / "herdr-core"

    def run(*arguments: str, text: str = "") -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            [str(binary), *arguments], env=env, input=text,
            capture_output=True, text=True, check=False, timeout=5,
        )

    assert run("ls", "--json").returncode == 64
    (tmp_path / ".ghosthub-demo-scratch").touch()
    assert json.loads(run("ls", "--json").stdout) == {"terminals": []}
    (tmp_path / "herdr-core-enabled").touch()
    terminals = json.loads(run("ls", "--json").stdout)["terminals"]
    assert [terminal["address"] for terminal in terminals] == ["t7", "t8"]
    attached = run("attach", terminals[0]["address"], text="hello\n")
    assert attached.returncode == 0
    assert "Checkout review" in attached.stdout
    assert attached.stdout.endswith("hello\n")
    assert run("attach", "missing").returncode == 64


def test_demo_herdr_emits_marker_framed_realistic_inventory(
    tmp_path: Path,
) -> None:
    scratch = tmp_path / "scratch"
    scratch.mkdir(mode=0o700)
    (scratch / ".ghosthub-demo-scratch").touch()
    env = {
        **os.environ,
        "PATH": f"{DEMO / 'bin'}{os.pathsep}{os.environ['PATH']}",
        "GHOSTHUB_DEMO_SCRATCH": str(scratch),
    }

    result = run_bash(
        "printf 'GHOSTHUB_HERDR_JSON\\n'; herdr session list --json",
        env=env,
    )

    assert result.returncode == 0, result.stderr
    marker, payload = result.stdout.split("\n", maxsplit=1)
    assert marker == "GHOSTHUB_HERDR_JSON"
    sessions = json.loads(payload)["sessions"]
    assert [session["name"] for session in sessions if session["running"]] == [
        "default",
        "release-review",
    ]
    assert sessions[0]["default"] is True
    assert sessions[2]["running"] is False
    assert sessions[2]["socket_path"].endswith("/herdr.sock")


def test_demo_herdr_lifecycle_updates_observable_inventory(tmp_path: Path) -> None:
    scratch = tmp_path / "scratch"
    scratch.mkdir(mode=0o700)
    (scratch / ".ghosthub-demo-scratch").touch()
    env = {
        **os.environ,
        "PATH": f"{DEMO / 'bin'}{os.pathsep}{os.environ['PATH']}",
        "GHOSTHUB_DEMO_SCRATCH": str(scratch),
    }

    stopped = run_bash("herdr session stop release-review --json", env=env)
    assert stopped.returncode == 0, stopped.stderr
    assert json.loads(stopped.stdout)["stopped"] is True

    listed = run_bash("herdr session list --json", env=env)
    sessions = {item["name"]: item for item in json.loads(listed.stdout)["sessions"]}
    assert sessions["release-review"]["running"] is False

    deleted = run_bash("herdr session delete archived --json", env=env)
    assert deleted.returncode == 0, deleted.stderr
    assert json.loads(deleted.stdout)["deleted"] is True
    listed = run_bash("herdr session list --json", env=env)
    assert "archived" not in {
        item["name"] for item in json.loads(listed.stdout)["sessions"]
    }


def test_demo_herdr_requires_staged_scratch_ownership(tmp_path: Path) -> None:
    scratch = tmp_path / "scratch"
    scratch.mkdir(mode=0o700)
    env = {
        **os.environ,
        "PATH": f"{DEMO / 'bin'}{os.pathsep}{os.environ['PATH']}",
        "GHOSTHUB_DEMO_SCRATCH": str(scratch),
    }

    result = run_bash("herdr session list --json", env=env)

    assert result.returncode == 64
    assert result.stdout == ""
    assert "demo scratch is not staged" in result.stderr


def run_zellij_until_render(
    fixture: Path,
    arguments: list[str],
    *,
    env: dict[str, str],
    expected_output: str,
) -> tuple[str, str]:
    process = subprocess.Popen(
        [str(fixture), *arguments],
        cwd=ROOT,
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        start_new_session=True,
    )
    assert process.stdout is not None
    assert process.stderr is not None
    stdout = bytearray()
    stderr = bytearray()
    expected = expected_output.encode()
    deadline = time.monotonic() + 5

    try:
        with selectors.DefaultSelector() as selector:
            selector.register(process.stdout, selectors.EVENT_READ, stdout)
            selector.register(process.stderr, selectors.EVENT_READ, stderr)
            while expected not in stdout and process.poll() is None:
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    break
                events = selector.select(timeout=remaining)
                if not events:
                    break
                for key, _ in events:
                    chunk = os.read(key.fd, 4096)
                    if chunk:
                        key.data.extend(chunk)
                    else:
                        selector.unregister(key.fileobj)
                if not selector.get_map():
                    break
    finally:
        if process.poll() is None:
            with contextlib.suppress(ProcessLookupError):
                os.killpg(process.pid, signal.SIGTERM)
        try:
            remaining_stdout, remaining_stderr = process.communicate(timeout=1)
        except subprocess.TimeoutExpired:
            with contextlib.suppress(ProcessLookupError):
                os.killpg(process.pid, signal.SIGKILL)
            remaining_stdout, remaining_stderr = process.communicate(timeout=1)
        stdout.extend(remaining_stdout)
        stderr.extend(remaining_stderr)
    return stdout.decode(errors="replace"), stderr.decode(errors="replace")


@pytest.mark.parametrize(
    ("fixture_name", "scratch_variable", "render_prefix", "kill_name"),
    [
        (
            "bin/zellij",
            "GHOSTHUB_DEMO_SCRATCH",
            "Zellij demo session",
            "-release",
        ),
        (
            "remote/zellij",
            "GHOSTHUB_DEMO_REMOTE_SCRATCH",
            "Remote Zellij demo session",
            "gpu-console",
        ),
    ],
)
def test_demo_zellij_accepts_hardened_session_arguments(
    tmp_path: Path,
    fixture_name: str,
    scratch_variable: str,
    render_prefix: str,
    kill_name: str,
) -> None:
    scratch = tmp_path / "zellij"
    scratch.mkdir(mode=0o700)
    (scratch / ".ghosthub-demo-scratch").touch()
    fixture = DEMO / fixture_name
    env = {**os.environ, scratch_variable: str(scratch)}
    attached_expected = f"{render_prefix}: release"
    created_expected = f"{render_prefix}: -new-release"

    attached, attach_error = run_zellij_until_render(
        fixture,
        ["attach", "release"],
        env=env,
        expected_output=attached_expected,
    )
    # Zellij 0.45.1 treats arguments after `--` as an initial command, so the
    # faux must refuse the form that leaves the session unnamed.
    separated = subprocess.run(
        [str(fixture), "attach", "--", "release"],
        cwd=ROOT,
        env=env,
        text=True,
        capture_output=True,
        check=False,
    )
    created, create_error = run_zellij_until_render(
        fixture,
        ["--session=-new-release"],
        env=env,
        expected_output=created_expected,
    )
    killed = subprocess.run(
        [str(fixture), "kill-session", "--", kill_name],
        cwd=ROOT,
        env=env,
        text=True,
        capture_output=True,
        check=False,
    )

    assert attached_expected in attached, attach_error
    assert separated.returncode == 64
    assert created_expected in created, create_error
    assert killed.returncode == 0, killed.stderr
    assert (scratch / f"zellij-killed-{kill_name}").is_file()


def test_demo_kwt_projects_include_registration_fingerprints(tmp_path: Path) -> None:
    result = subprocess.run(
        [str(DEMO / "bin/kwt"), "projects", "--json"],
        cwd=ROOT,
        env={**os.environ, "GHOSTHUB_DEMO_SCRATCH": str(tmp_path)},
        text=True,
        capture_output=True,
        check=False,
    )

    assert result.returncode == 0, result.stderr
    projects = json.loads(result.stdout)
    assert projects
    assert all(project.get("registration_fingerprint") for project in projects)


def test_demo_kwt_sends_rex_commands_to_the_private_rex_server(tmp_path: Path) -> None:
    helpers = tmp_path / "Helpers"
    helpers.mkdir()
    shutil.copy(DEMO / "bin" / "kwt", helpers / "kwt")
    packaged = helpers / "kwt-packaged"
    packaged.write_text('#!/bin/sh\nprintf "%s\\n" "$REX_SERVER" "$@"\n')
    packaged.chmod(0o700)
    scratch = tmp_path / "scratch"
    (scratch / "rex").mkdir(parents=True)
    env = {**os.environ, "GHOSTHUB_DEMO_SCRATCH": str(scratch)}

    def kwt(*arguments: str) -> str:
        return subprocess.run(
            [str(helpers / "kwt"), *arguments],
            env=env,
            text=True,
            capture_output=True,
            check=True,
        ).stdout

    assert json.loads(kwt("rex", "ls", "--json"))["status"] == "not_installed"

    socket_path = scratch / "rex" / "rex.sock"
    with contextlib.closing(socket.socket(socket.AF_UNIX)) as server:
        server.bind(str(socket_path))
        assert kwt("rex", "control", "session:demo").splitlines() == [
            f"unix://{socket_path}", "rex", "control", "session:demo",
        ]


def test_stopping_the_demo_rex_server_leaves_other_rex_servers_running(tmp_path: Path) -> None:
    # The "." in the scratch path must match only itself.
    scratch = tmp_path / "demo.1"
    root = scratch / "rex"
    root.mkdir(parents=True)

    def start_detached(state_dir: Path) -> int:
        # Detach so launchd reaps the process once it stops, as it does for the
        # server run.sh leaves behind.
        launcher = subprocess.run(
            [
                "bash", "-c",
                'nohup "$0" -c "import time; time.sleep(60)" --state-dir "$1" '
                '>/dev/null 2>&1 & echo $!',
                sys.executable, str(state_dir),
            ],
            text=True,
            capture_output=True,
            check=True,
        )
        return int(launcher.stdout)

    def running(pid: int) -> bool:
        try:
            os.kill(pid, 0)
        except ProcessLookupError:
            return False
        return True

    def stop() -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            ["bash", "-c", 'source website/demo/rex.sh && demo_stop_rex "$1"', "stop", str(scratch)],
            cwd=ROOT,
            env={**os.environ, "GHOSTHUB_DEMO_REX_BINARY": ""},
            text=True,
            capture_output=True,
            check=False,
        )

    demo = start_detached(root / "state")
    # Stale records can name a process the demo did not start, including Rex
    # servers whose state directories look like the demo's.
    others = [
        start_detached(tmp_path / "demoX1" / "rex" / "state"),
        start_detached(root / "state-old"),
    ]
    try:
        for other in others:
            (root / "server.pid").write_text(f"{other}\n")
            result = stop()
            assert result.returncode == 0, result.stderr
            assert running(other)

        (root / "server.pid").write_text(f"{demo}\n")
        result = stop()
        assert result.returncode == 0, result.stderr
        assert not running(demo)
        assert not (root / "server.pid").exists()
    finally:
        for pid in (demo, *others):
            with contextlib.suppress(ProcessLookupError):
                os.kill(pid, signal.SIGKILL)


def test_demo_kwt_reports_empty_directory_workspace_inventory(tmp_path: Path) -> None:
    result = subprocess.run(
        [str(DEMO / "bin/kwt"), "workspace", "list", "--json"],
        cwd=ROOT,
        env={**os.environ, "GHOSTHUB_DEMO_SCRATCH": str(tmp_path)},
        text=True,
        capture_output=True,
        check=False,
    )

    assert result.returncode == 0, result.stderr
    assert json.loads(result.stdout) == []


@pytest.mark.parametrize(
    ("launcher_shell", "launcher_zdotdir"),
    [
        ("/bin/zsh", "/tmp/personal-zdotdir"),
        ("/opt/homebrew/bin/fish", ""),
    ],
)
def test_demo_session_ignores_launcher_shell_configuration(
    tmp_path: Path, launcher_shell: str, launcher_zdotdir: str
) -> None:
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    capture = tmp_path / "tmux-args"
    tmux = bin_dir / "tmux"
    tmux.write_text(
        "#!/usr/bin/env bash\n"
        "printf 'CALL\\0' >> \"$CAPTURE\"\n"
        "printf '%s\\0' \"$@\" >> \"$CAPTURE\"\n"
    )
    tmux.chmod(0o755)
    scratch = tmp_path / "scratch"
    (scratch / "home").mkdir(parents=True)
    env = {
        **os.environ,
        "PATH": f"{bin_dir}{os.pathsep}{os.environ['PATH']}",
        "SHELL": launcher_shell,
        "ZDOTDIR": launcher_zdotdir,
        "CAPTURE": str(capture),
        "HELPER": str(DEMO / "shell.sh"),
        "SCRATCH": str(scratch),
    }

    result = run_bash(
        'source "$HELPER"; demo_new_session "$SCRATCH" demo /tmp "printf demo-ready"',
        env=env,
    )

    assert result.returncode == 0, result.stderr
    captured = capture.read_bytes().split(b"\0")
    assert captured[0] == b"CALL"
    assert captured[-1] == b""
    new_session = [argument.decode() for argument in captured[1:-1]]
    assert f"HOME={scratch}/home" in new_session
    assert f"ZDOTDIR={scratch}/home" in new_session
    assert "SHELL=/bin/zsh" in new_session
    assert new_session[-3:] == [
        "/bin/zsh",
        "-lc",
        "printf demo-ready\nexec /bin/zsh -l",
    ]
    if launcher_zdotdir:
        assert launcher_zdotdir not in new_session
    if launcher_shell != "/bin/zsh":
        assert launcher_shell not in new_session


@pytest.mark.skipif(sys.platform != "darwin", reason="ACL coverage targets macOS")
@pytest.mark.parametrize("acl_target", ["ancestor", "scratch"])
def test_scratch_guard_rejects_non_owner_write_acl(
    tmp_path: Path, acl_target: str
) -> None:
    parent = tmp_path / "parent"
    parent.mkdir(mode=0o700)
    scratch = parent / "scratch"
    if acl_target == "scratch":
        scratch.mkdir(mode=0o700)
        target = scratch
        allow_missing = ""
    else:
        target = parent
        allow_missing = "allow-missing"
    subprocess.run(
        ["chmod", "+a", "user:nobody allow add_file,delete_child", str(target)],
        check=True,
    )
    env = {
        **os.environ,
        "GUARD": str(DEMO / "scratch-guard.sh"),
        "SCRATCH": str(scratch),
        "ALLOW_MISSING": allow_missing,
    }

    result = run_bash(
        'source "$GUARD"; demo_scratch_guard "$SCRATCH" "$ALLOW_MISSING"', env=env
    )

    assert result.returncode != 0
    assert "write-capable ACL rights" in result.stderr


def write_fake_docker(bin_dir: Path) -> None:
    docker = bin_dir / "docker"
    docker.write_text(
        "#!/usr/bin/env bash\n"
        "case ${DOCKER_RESULT:?} in\n"
        "  success) echo \"$3\"; exit 0 ;;\n"
        "  missing) echo \"Error response from daemon: No such container: $3\" >&2; exit 1 ;;\n"
        "  failure) echo \"Cannot connect to the Docker daemon\" >&2; exit 1 ;;\n"
        "esac\n"
    )
    docker.chmod(0o755)


@pytest.mark.parametrize(
    ("docker_result", "record_exists"),
    [("success", False), ("missing", False), ("failure", True)],
)
def test_container_record_is_removed_only_after_confirmed_cleanup(
    tmp_path: Path, docker_result: str, record_exists: bool
) -> None:
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    write_fake_docker(bin_dir)
    record = tmp_path / "remote.cid"
    record.write_text("a" * 64 + "\n")
    env = {
        **os.environ,
        "PATH": f"{bin_dir}{os.pathsep}{os.environ['PATH']}",
        "DOCKER_RESULT": docker_result,
        "HELPER": str(DEMO / "docker-cleanup.sh"),
        "RECORD": str(record),
    }

    result = run_bash(
        'source "$HELPER"; demo_remove_recorded_container "$RECORD"', env=env
    )

    assert result.returncode == (1 if docker_result == "failure" else 0)
    assert record.exists() is record_exists


def test_failed_container_start_preserves_created_container_id(tmp_path: Path) -> None:
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    cid = "c" * 64
    docker = bin_dir / "docker"
    docker.write_text(
        "#!/usr/bin/env bash\n"
        "case $1 in\n"
        "  create)\n"
        "    while [[ $# -gt 0 ]]; do\n"
        "      if [[ $1 == --cidfile ]]; then printf '%s\\n' \"$CID\" > \"$2\"; fi\n"
        "      shift\n"
        "    done\n"
        "    exit 0 ;;\n"
        "  start) echo 'container failed to start' >&2; exit 1 ;;\n"
        "esac\n"
    )
    docker.chmod(0o755)
    record = tmp_path / "remote.cid"
    env = {
        **os.environ,
        "PATH": f"{bin_dir}{os.pathsep}{os.environ['PATH']}",
        "CID": cid,
        "HELPER": str(DEMO / "docker-cleanup.sh"),
        "RECORD": str(record),
    }

    result = run_bash(
        'source "$HELPER"; demo_create_recorded_container "$RECORD" image-name',
        env=env,
    )

    assert result.returncode != 0
    assert record.read_text().strip() == cid


def test_ambiguous_container_create_preserves_empty_record(tmp_path: Path) -> None:
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    docker = bin_dir / "docker"
    docker.write_text(
        "#!/usr/bin/env bash\n"
        "if [[ $1 == create ]]; then exit 1; fi\n"
        "if [[ $1 == container && $2 == ls ]]; then exit 1; fi\n"
        "exit 1\n"
    )
    docker.chmod(0o755)
    record = tmp_path / "remote.cid"
    env = {
        **os.environ,
        "PATH": f"{bin_dir}{os.pathsep}{os.environ['PATH']}",
        "HELPER": str(DEMO / "docker-cleanup.sh"),
        "RECORD": str(record),
    }

    created = run_bash(
        'source "$HELPER"; demo_create_recorded_container "$RECORD" image-name',
        env=env,
    )
    removed = run_bash(
        'source "$HELPER"; demo_remove_recorded_container "$RECORD"', env=env
    )

    assert created.returncode != 0
    assert removed.returncode != 0
    assert record.exists()
    assert record.read_text() == ""
    assert "ambiguous" in removed.stderr


@pytest.mark.skipif(sys.platform != "darwin", reason="demo scripts target macOS stat")
def test_teardown_preserves_scratch_when_docker_cleanup_fails(tmp_path: Path) -> None:
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    write_fake_docker(bin_dir)
    scratch = tmp_path / "scratch"
    scratch.mkdir(mode=0o700)
    (scratch / ".ghosthub-demo-scratch").touch()
    (scratch / "remote.cid").write_text("b" * 64 + "\n")
    env = {
        **os.environ,
        "PATH": f"{bin_dir}{os.pathsep}{os.environ['PATH']}",
        "DOCKER_RESULT": "failure",
        "GHOSTHUB_DEMO_SCRATCH": str(scratch),
    }

    result = subprocess.run(
        ["bash", str(DEMO / "teardown.sh")],
        cwd=ROOT,
        env=env,
        text=True,
        capture_output=True,
        check=False,
    )

    assert result.returncode != 0
    assert scratch.is_dir()
    assert (scratch / "remote.cid").is_file()


@pytest.mark.skipif(sys.platform != "darwin", reason="demo scripts target macOS")
def test_teardown_recovers_retained_live_launch(tmp_path: Path) -> None:
    scratch = tmp_path / "scratch"
    executable = scratch / "app/Ghosthub.app/Contents/MacOS/Ghosthub"
    executable.parent.mkdir(parents=True)
    scratch.chmod(0o700)
    (scratch / ".ghosthub-demo-scratch").touch()
    state = scratch / "retained-pid"
    source = tmp_path / "retained.c"
    source.write_text(
        "#include <stdio.h>\n"
        "#include <stdlib.h>\n"
        "#include <unistd.h>\n"
        "int main(int argc, char **argv) {\n"
        "  int ready[2];\n"
        "  if (argc != 2 || pipe(ready) != 0) return 1;\n"
        "  pid_t pid = fork();\n"
        "  if (pid < 0) return 1;\n"
        "  if (pid > 0) {\n"
        "    char byte;\n"
        "    close(ready[1]);\n"
        "    int result = read(ready[0], &byte, 1) == 1 ? 0 : 1;\n"
        "    close(ready[0]);\n"
        "    return result;\n"
        "  }\n"
        "  close(ready[0]);\n"
        "  if (setsid() < 0) _exit(1);\n"
        "  FILE *f = fopen(argv[1], \"w\");\n"
        "  if (!f) _exit(1);\n"
        "  fprintf(f, \"%d\\n\", getpid());\n"
        "  fclose(f);\n"
        "  if (write(ready[1], \"x\", 1) != 1) _exit(1);\n"
        "  close(ready[1]);\n"
        "  sleep(120);\n"
        "  return 0;\n"
        "}\n"
    )
    subprocess.run(["cc", "-o", str(executable), str(source)], check=True)
    subprocess.run([str(executable), str(state)], check=True)
    child_pid = int(state.read_text().strip())
    launch_dir = scratch / ".launch.retained"
    launch_dir.mkdir()
    (launch_dir / "app.pid").write_text(f"{child_pid}\n")

    try:
        result = subprocess.run(
            ["bash", str(DEMO / "teardown.sh")],
            cwd=ROOT,
            env={**os.environ, "GHOSTHUB_DEMO_SCRATCH": str(scratch)},
            text=True,
            capture_output=True,
            check=False,
        )

        assert result.returncode == 0, result.stderr
        assert not scratch.exists()
        with pytest.raises(ProcessLookupError):
            os.kill(child_pid, 0)
    finally:
        try:
            os.kill(child_pid, 0)
        except ProcessLookupError:
            pass
        else:
            os.kill(child_pid, signal.SIGKILL)


@pytest.mark.skipif(sys.platform != "darwin", reason="demo scripts target macOS")
def test_teardown_preserves_scratch_when_tmux_shutdown_is_unconfirmed(
    tmp_path: Path,
) -> None:
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    tmux = bin_dir / "tmux"
    tmux.write_text(
        "#!/usr/bin/env bash\n"
        "if [[ $3 == kill-server ]]; then echo 'kill failed' >&2; exit 1; fi\n"
        "if [[ $3 == list-sessions ]]; then echo 'demo: 1 windows'; exit 0; fi\n"
        "exit 1\n"
    )
    tmux.chmod(0o755)
    with tempfile.TemporaryDirectory(prefix="ghosthub-", dir="/tmp") as short_root:
        scratch = Path(short_root) / "scratch"
        socket_path = scratch / "tmux" / f"tmux-{os.getuid()}" / "default"
        socket_path.parent.mkdir(parents=True)
        scratch.chmod(0o700)
        (scratch / ".ghosthub-demo-scratch").touch()
        listener = socket.socket(socket.AF_UNIX)
        listener.bind(str(socket_path))
        try:
            env = {
                **os.environ,
                "PATH": f"{bin_dir}{os.pathsep}{os.environ['PATH']}",
                "GHOSTHUB_DEMO_SCRATCH": str(scratch),
                "GHOSTHUB_DEMO_TMUX_STOP_ATTEMPTS": "2",
                "GHOSTHUB_DEMO_TMUX_STOP_DELAY": "0",
            }
            result = subprocess.run(
                ["bash", str(DEMO / "teardown.sh")],
                cwd=ROOT,
                env=env,
                text=True,
                capture_output=True,
                check=False,
            )
        finally:
            listener.close()

        assert result.returncode != 0
        assert "remains active" in result.stderr
        assert scratch.is_dir()


@pytest.mark.skipif(sys.platform != "darwin", reason="demo scripts target macOS")
def test_tmux_kill_error_is_ignored_only_after_no_server_probe(tmp_path: Path) -> None:
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    tmux = bin_dir / "tmux"
    tmux.write_text(
        "#!/usr/bin/env bash\n"
        "if [[ $3 == kill-server ]]; then echo 'kill raced with exit' >&2; exit 1; fi\n"
        "if [[ $3 == list-sessions ]]; then echo \"no server running on $2\" >&2; exit 1; fi\n"
        "exit 1\n"
    )
    tmux.chmod(0o755)
    with tempfile.TemporaryDirectory(prefix="ghosthub-", dir="/tmp") as short_root:
        socket_path = Path(short_root) / "tmux.sock"
        listener = socket.socket(socket.AF_UNIX)
        listener.bind(str(socket_path))
        try:
            env = {
                **os.environ,
                "PATH": f"{bin_dir}{os.pathsep}{os.environ['PATH']}",
                "HELPER": str(DEMO / "tmux.sh"),
                "SOCKET": str(socket_path),
            }
            result = run_bash(
                'source "$HELPER"; demo_stop_tmux_server "$SOCKET"', env=env
            )
        finally:
            listener.close()

        assert result.returncode == 0, result.stderr


@pytest.mark.skipif(shutil.which("ssh-keygen") is None, reason="ssh-keygen unavailable")
def test_known_hosts_replacement_does_not_touch_real_old_backup(tmp_path: Path) -> None:
    ssh_dir = tmp_path / ".ssh"
    ssh_dir.mkdir(mode=0o700)
    first_key = tmp_path / "first"
    second_key = tmp_path / "second"
    for key in (first_key, second_key):
        subprocess.run(
            ["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", str(key)],
            check=True,
        )
    first_public = first_key.with_suffix(".pub").read_text().split()
    second_public = second_key.with_suffix(".pub").read_text().split()
    host = "[127.0.0.1]:2201"
    known_hosts = ssh_dir / "known_hosts"
    known_hosts.write_text(
        f"{host} {first_public[0]} {first_public[1]}\n"
        f"example.test {first_public[0]} {first_public[1]}\n"
    )
    old_backup = ssh_dir / "known_hosts.old"
    old_backup.write_text("user backup must survive\n")
    additions = tmp_path / "additions"
    additions.write_text(f"{host} {second_public[0]} {second_public[1]}\n")
    env = {
        **os.environ,
        "HELPER": str(DEMO / "known-hosts.sh"),
        "HOST_ENTRY": host,
        "ADDITIONS": str(additions),
        "KNOWN_HOSTS": str(known_hosts),
    }

    result = run_bash(
        'source "$HELPER"; demo_known_hosts_replace "$HOST_ENTRY" "$ADDITIONS" "$KNOWN_HOSTS"',
        env=env,
    )

    assert result.returncode == 0, result.stderr
    assert old_backup.read_text() == "user backup must survive\n"
    contents = known_hosts.read_text()
    assert f"example.test {first_public[0]} {first_public[1]}" in contents
    assert f"{host} {first_public[0]} {first_public[1]}" not in contents
    assert f"{host} {second_public[0]} {second_public[1]}" in contents
    assert not list(ssh_dir.glob(".ghosthub-known-hosts.*"))


@pytest.mark.skipif(shutil.which("ssh-keygen") is None, reason="ssh-keygen unavailable")
def test_known_hosts_addition_gets_separator_after_unterminated_line(tmp_path: Path) -> None:
    ssh_dir = tmp_path / ".ssh"
    ssh_dir.mkdir(mode=0o700)
    key = tmp_path / "key"
    subprocess.run(
        ["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", str(key)],
        check=True,
    )
    public = key.with_suffix(".pub").read_text().split()
    existing = f"example.test {public[0]} {public[1]}"
    addition = f"[127.0.0.1]:2201 {public[0]} {public[1]}\n"
    known_hosts = ssh_dir / "known_hosts"
    known_hosts.write_text(existing)
    additions = tmp_path / "additions"
    additions.write_text(addition)
    env = {
        **os.environ,
        "HELPER": str(DEMO / "known-hosts.sh"),
        "ADDITIONS": str(additions),
        "KNOWN_HOSTS": str(known_hosts),
    }

    result = run_bash(
        'source "$HELPER"; demo_known_hosts_replace host "$ADDITIONS" "$KNOWN_HOSTS"',
        env=env,
    )

    assert result.returncode == 0, result.stderr
    assert known_hosts.read_text() == f"{existing}\n{addition}"


@pytest.mark.skipif(sys.platform != "darwin", reason="process path coverage targets macOS")
def test_recorded_process_uses_literal_executable_path(tmp_path: Path) -> None:
    scratch = tmp_path / "demo[+].path"
    scratch.mkdir()
    source = tmp_path / "sleeper.c"
    source.write_text("#include <unistd.h>\nint main(void) { sleep(30); return 0; }\n")
    executable = scratch / "Ghosthub"
    subprocess.run(["cc", "-o", str(executable), str(source)], check=True)
    other_executable = scratch / "OtherGhosthub"
    shutil.copy2(executable, other_executable)
    record = scratch / "app.pid"
    env = {
        **os.environ,
        "HELPER": str(DEMO / "process.sh"),
        "EXECUTABLE": str(executable),
        "OTHER_EXECUTABLE": str(other_executable),
        "RECORD": str(record),
    }

    result = run_bash(
        'source "$HELPER"; '
        '"$EXECUTABLE" & pid=$!; '
        'demo_record_process "$pid" "$RECORD" "$EXECUTABLE"; '
        '[[ "$(demo_require_recorded_process "$RECORD" "$EXECUTABLE")" == "$pid" ]]; '
        'if demo_stop_recorded_process "$RECORD" "$OTHER_EXECUTABLE" 2>/dev/null; then exit 1; fi; '
        'kill -0 "$pid"; '
        'demo_stop_recorded_process "$RECORD" "$EXECUTABLE"; '
        'wait "$pid" 2>/dev/null || true',
        env=env,
    )

    assert result.returncode == 0, result.stderr
    assert not record.exists()


def test_published_process_record_cleanup_requires_same_inode(tmp_path: Path) -> None:
    owner = tmp_path / "launch.pid"
    published = tmp_path / "app.pid"
    owner.write_text("123\n")
    os.link(owner, published)
    env = {
        **os.environ,
        "HELPER": str(DEMO / "process.sh"),
        "OWNER": str(owner),
        "PUBLISHED": str(published),
    }

    result = run_bash(
        'set -e; source "$HELPER"; '
        'demo_remove_matching_process_record "$OWNER" "$PUBLISHED"; '
        '[[ ! -e "$PUBLISHED" ]]; '
        'printf "123\\n" > "$PUBLISHED"; '
        'demo_remove_matching_process_record "$OWNER" "$PUBLISHED"; '
        '[[ -e "$PUBLISHED" ]]',
        env=env,
    )

    assert result.returncode == 0, result.stderr


def test_published_process_record_cleanup_waits_for_concurrent_replacement(
    tmp_path: Path,
) -> None:
    owner = tmp_path / "launch.pid"
    published = tmp_path / "app.pid"
    cleanup_started = tmp_path / "cleanup-started"
    owner.write_text("123\n")
    os.link(owner, published)
    env = {
        **os.environ,
        "HELPER": str(DEMO / "process.sh"),
        "OWNER": str(owner),
        "PUBLISHED": str(published),
        "CLEANUP_STARTED": str(cleanup_started),
    }
    result = run_bash(
        'set -e; source "$HELPER"; '
        'demo_acquire_process_record_lock "$PUBLISHED"; '
        'trap \'rm -f "$PUBLISHED.lock"\' EXIT; '
        '(touch "$CLEANUP_STARTED"; '
        'demo_remove_matching_process_record "$OWNER" "$PUBLISHED") & '
        'cleanup_pid=$!; '
        'while [[ ! -e "$CLEANUP_STARTED" ]]; do sleep 0.01; done; '
        'sleep 0.05; kill -0 "$cleanup_pid"; '
        'rm -f "$PUBLISHED"; printf "456\\n" > "$PUBLISHED"; '
        'demo_release_process_record_lock "$PUBLISHED"; '
        'wait "$cleanup_pid"; trap - EXIT; '
        '[[ "$(cat "$PUBLISHED")" == 456 ]]',
        env=env,
    )

    assert result.returncode == 0, result.stderr


def stage_launch_test_app(tmp_path: Path) -> tuple[Path, Path, Path]:
    scratch = tmp_path / "scratch"
    executable = scratch / "app/Ghosthub.app/Contents/MacOS/Ghosthub"
    executable.parent.mkdir(parents=True)
    home = scratch / "home"
    home.mkdir()
    (scratch / "ghosthub-config").mkdir()
    (scratch / "ghosthub-state").mkdir()
    (scratch / ".ghosthub-demo-scratch").touch()
    scratch.chmod(0o700)
    state = scratch / "child-state"
    source = tmp_path / "app.m"
    source.write_text(
        "#import <Cocoa/Cocoa.h>\n"
        "#include <stdio.h>\n"
        "#include <stdlib.h>\n"
        "#include <string.h>\n"
        "#include <unistd.h>\n"
        "int main(void) {\n"
        "  char path[4096];\n"
        "  snprintf(path, sizeof(path), \"%s/child-state\",\n"
        "           getenv(\"GHOSTHUB_DEMO_SCRATCH\"));\n"
        "  FILE *f = fopen(path, \"w\");\n"
        "  const char *ssh_auth_sock = getenv(\"SSH_AUTH_SOCK\");\n"
        "  fprintf(f, \"%d\\n%s\\n%s\\n%s\\n\", getpid(), getenv(\"SHELL\"),\n"
        "          getenv(\"ZDOTDIR\"), ssh_auth_sock ? ssh_auth_sock : \"\");\n"
        "  fclose(f);\n"
        "  @autoreleasepool {\n"
        "    NSApplication *app = [NSApplication sharedApplication];\n"
        "    [app performSelector:@selector(terminate:) withObject:nil afterDelay:120];\n"
        "    [app run];\n"
        "  }\n"
        "  return 0;\n"
        "}\n"
    )
    subprocess.run(["cc", "-framework", "Cocoa", "-o", str(executable), str(source)], check=True)
    with (executable.parents[1] / "Info.plist").open("wb") as plist:
        plistlib.dump(
            {
                "CFBundleExecutable": executable.name,
                "CFBundleIdentifier": "com.ghosthub.demo.cleanup-test",
                "CFBundleName": "Ghosthub Demo Cleanup Test",
                "CFBundlePackageType": "APPL",
                "LSUIElement": True,
            },
            plist,
        )
    dylib_source = tmp_path / "demohost.c"
    dylib_source.write_text("void ghosthub_demo_test(void) {}\n")
    subprocess.run(
        [
            "cc",
            "-dynamiclib",
            "-o",
            str(scratch / "libdemohost.dylib"),
            str(dylib_source),
        ],
        check=True,
    )
    return scratch, executable, state


@pytest.mark.skipif(sys.platform != "darwin", reason="demo launch targets macOS")
def test_launch_helper_reaps_app_when_pid_record_cannot_be_published(
    tmp_path: Path,
) -> None:
    scratch, executable, _ = stage_launch_test_app(tmp_path)
    app = executable.parents[2]
    ssh_auth_sock = str(tmp_path / "agent.sock")

    result = subprocess.run(
        [
            "/usr/bin/swift",
            str(DEMO / "launch.swift"),
            str(app),
            str(executable),
            str(scratch / "launch-owner.pid"),
            str(scratch / "missing/app.pid"),
            "00",
            "00",
            str(DEMO),
            str(scratch),
            ssh_auth_sock,
        ],
        cwd=ROOT,
        text=True,
        capture_output=True,
        check=False,
    )

    assert result.returncode != 0
    child_pid = (scratch / "launch-owner.pid").read_text().strip()
    with pytest.raises(ProcessLookupError):
        os.kill(int(child_pid), 0)


@pytest.mark.skipif(sys.platform != "darwin", reason="demo launch targets macOS")
def test_run_records_exact_launchservices_pid_and_forwards_ssh_agent(
    tmp_path: Path,
) -> None:
    scratch, executable, state = stage_launch_test_app(tmp_path)
    ssh_auth_sock = str(tmp_path / "agent.sock")
    env = {
        **os.environ,
        "SHELL": "/opt/homebrew/bin/fish",
        "ZDOTDIR": "/tmp/personal-zdotdir",
        "SSH_AUTH_SOCK": ssh_auth_sock,
        "GHOSTHUB_DEMO_SCRATCH": str(scratch),
    }

    result = subprocess.run(
        ["bash", str(DEMO / "run.sh")],
        cwd=ROOT,
        env=env,
        text=True,
        capture_output=True,
        check=False,
    )

    try:
        assert result.returncode == 0, result.stderr
        child_pid, child_shell, child_zdotdir, child_ssh_auth_sock = (
            state.read_text().splitlines()
        )
        assert (scratch / "app.pid").read_text().strip() == child_pid
        assert child_shell == "/bin/zsh"
        assert child_zdotdir == str(scratch / "home")
        assert child_ssh_auth_sock == ssh_auth_sock
        os.kill(int(child_pid), 0)
    finally:
        cleanup = run_bash(
            'source "$HELPER"; demo_stop_recorded_process "$RECORD" "$EXECUTABLE"',
            env={
                **os.environ,
                "HELPER": str(DEMO / "process.sh"),
                "RECORD": str(scratch / "app.pid"),
                "EXECUTABLE": str(executable),
            },
        )
        assert cleanup.returncode == 0, cleanup.stderr


@pytest.mark.parametrize(
    ("behavior", "expected_code", "expected_backup"),
    [
        ("match", 0, "host-key-line\n"),
        ("no_match", 0, ""),
        ("partial_failure", 1, None),
        ("interrupted", 1, None),
    ],
)
def test_known_hosts_backup_is_published_only_after_successful_query(
    tmp_path: Path,
    behavior: str,
    expected_code: int,
    expected_backup: str | None,
) -> None:
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    ssh_keygen = bin_dir / "ssh-keygen"
    ssh_keygen.write_text(
        "#!/usr/bin/env bash\n"
        "case $BACKUP_BEHAVIOR in\n"
        "  match) printf '# Host found\\nhost-key-line\\n'; exit 0 ;;\n"
        "  no_match) exit 1 ;;\n"
        "  partial_failure) echo host-key-line; echo 'read failed' >&2; exit 1 ;;\n"
        "  interrupted) echo host-key-line; exit 130 ;;\n"
        "esac\n"
    )
    ssh_keygen.chmod(0o755)
    known_hosts = tmp_path / "known_hosts"
    known_hosts.write_text("original contents\n")
    backup = tmp_path / "known_hosts.saved"
    env = {
        **os.environ,
        "PATH": f"{bin_dir}{os.pathsep}{os.environ['PATH']}",
        "BACKUP_BEHAVIOR": behavior,
        "HELPER": str(DEMO / "known-hosts.sh"),
        "KNOWN_HOSTS": str(known_hosts),
        "BACKUP": str(backup),
    }

    result = run_bash(
        'source "$HELPER"; demo_known_hosts_save host "$BACKUP" "$KNOWN_HOSTS"',
        env=env,
    )

    assert result.returncode == expected_code
    if expected_backup is None:
        assert not backup.exists()
    else:
        assert backup.read_text() == expected_backup


@pytest.mark.skipif(sys.platform != "darwin", reason="metadata coverage targets macOS")
@pytest.mark.parametrize("target_mode", [0o640, 0o400])
def test_known_hosts_symlink_and_target_metadata_are_preserved(
    tmp_path: Path, target_mode: int
) -> None:
    ssh_dir = tmp_path / ".ssh"
    target_dir = tmp_path / "shared-ssh"
    ssh_dir.mkdir(mode=0o700)
    target_dir.mkdir(mode=0o700)
    key = tmp_path / "key"
    subprocess.run(
        ["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", str(key)],
        check=True,
    )
    public = key.with_suffix(".pub").read_text().split()
    host = "[127.0.0.1]:2201"
    target = target_dir / "known_hosts"
    target.write_text(f"{host} {public[0]} {public[1]}\n")
    subprocess.run(
        ["xattr", "-w", "com.ghosthub.demo-test", "preserve me", str(target)],
        check=True,
    )
    username = pwd.getpwuid(os.getuid()).pw_name
    subprocess.run(
        ["chmod", "+a", f"user:{username} allow read", str(target)],
        check=True,
    )
    target.chmod(target_mode)
    acl_before = subprocess.run(
        ["ls", "-le", str(target)], text=True, capture_output=True, check=True
    ).stdout.splitlines()[1:]
    known_hosts = ssh_dir / "known_hosts"
    link_target = Path("..") / target_dir.name / target.name
    known_hosts.symlink_to(link_target)
    additions = tmp_path / "empty-additions"
    additions.touch()
    env = {
        **os.environ,
        "HELPER": str(DEMO / "known-hosts.sh"),
        "HOST_ENTRY": host,
        "ADDITIONS": str(additions),
        "KNOWN_HOSTS": str(known_hosts),
    }

    result = run_bash(
        'source "$HELPER"; demo_known_hosts_replace "$HOST_ENTRY" "$ADDITIONS" "$KNOWN_HOSTS"',
        env=env,
    )

    assert result.returncode == 0, result.stderr
    assert known_hosts.is_symlink()
    assert os.readlink(known_hosts) == str(link_target)
    assert target.read_text() == ""
    assert target.stat().st_mode & 0o777 == target_mode
    attribute = subprocess.run(
        ["xattr", "-p", "com.ghosthub.demo-test", str(target)],
        text=True,
        capture_output=True,
        check=True,
    ).stdout
    assert attribute.rstrip("\n") == "preserve me"
    acl_after = subprocess.run(
        ["ls", "-le", str(target)], text=True, capture_output=True, check=True
    ).stdout.splitlines()[1:]
    assert acl_after == acl_before
    assert not list(target_dir.glob(".ghosthub-known-hosts.*"))


@pytest.mark.skipif(sys.platform != "darwin", reason="ACL coverage targets macOS")
def test_known_hosts_rejects_acl_writable_target_directory(tmp_path: Path) -> None:
    ssh_dir = tmp_path / ".ssh"
    ssh_dir.mkdir(mode=0o700)
    subprocess.run(
        ["chmod", "+a", "user:nobody allow add_file,delete_child", str(ssh_dir)],
        check=True,
    )
    known_hosts = ssh_dir / "known_hosts"
    known_hosts.touch(mode=0o600)
    additions = tmp_path / "additions"
    additions.touch()
    env = {
        **os.environ,
        "HELPER": str(DEMO / "known-hosts.sh"),
        "ADDITIONS": str(additions),
        "KNOWN_HOSTS": str(known_hosts),
    }

    result = run_bash(
        'source "$HELPER"; demo_known_hosts_replace host "$ADDITIONS" "$KNOWN_HOSTS"',
        env=env,
    )

    assert result.returncode != 0
    assert "write-capable ACL rights" in result.stderr
    assert not list(ssh_dir.glob(".ghosthub-known-hosts*"))


def make_offline_asset_tree(tmp_path: Path, *, trusted: bool) -> tuple[Path, dict[str, str]]:
    website = tmp_path / "website"
    scripts = website / "scripts"
    assets = website / "src" / "assets"
    fake_bin = tmp_path / "bin"
    scripts.mkdir(parents=True)
    assets.mkdir(parents=True)
    fake_bin.mkdir()
    shutil.copy2(ROOT / "website" / "scripts" / "sync-assets.sh", scripts)
    manifest = []
    for asset_name in WEBSITE_ASSET_NAMES:
        asset = assets / asset_name
        asset.write_bytes(f"unverified-{asset_name}".encode())
        if trusted:
            digest = hashlib.sha256(asset.read_bytes()).hexdigest()
            manifest.append(f"{digest}  src/assets/{asset_name}\n")
    if trusted:
        (assets / ".website-assets.synced").write_text("".join(manifest))
    for command in ("git", "curl"):
        path = fake_bin / command
        path.write_text("#!/usr/bin/env bash\nexit 1\n")
        path.chmod(0o755)
    env = {**os.environ, "PATH": f"{fake_bin}{os.pathsep}{os.environ['PATH']}"}
    return scripts / "sync-assets.sh", env


@pytest.mark.parametrize(("trusted", "expected_code"), [(False, 1), (True, 0)])
def test_offline_asset_reuse_requires_synced_provenance(
    tmp_path: Path, trusted: bool, expected_code: int
) -> None:
    script, env = make_offline_asset_tree(tmp_path, trusted=trusted)

    result = subprocess.run(
        ["bash", str(script)], env=env, text=True, capture_output=True, check=False
    )

    assert result.returncode == expected_code
    if not trusted:
        assert "is missing or stale" in result.stderr
    else:
        published = script.parents[1] / "docs" / "content" / "assets"
        assert all((published / name).is_file() for name in WEBSITE_ASSET_NAMES)


def make_stale_asset_cache(
    tmp_path: Path, *, file_present: bool
) -> tuple[Path, dict[str, str], Path]:
    script, env = make_offline_asset_tree(tmp_path, trusted=True)
    assets = script.parents[1] / "src" / "assets"
    manifest = assets / ".website-assets.synced"
    # Not the last name in the list: a failed cp of the last asset sets the
    # stage function's return status by accident and hides an ignored failure.
    omitted = "guide-rust-appearance.png"
    lines = manifest.read_text().splitlines(keepends=True)
    manifest.write_text(
        "".join(line for line in lines if not line.endswith(f"src/assets/{omitted}\n"))
    )
    if not file_present:
        (assets / omitted).unlink()
    return script, env, assets


@pytest.mark.parametrize("file_present", [False, True])
def test_offline_asset_cache_rejects_manifest_missing_current_asset(
    tmp_path: Path, file_present: bool
) -> None:
    script, env, assets = make_stale_asset_cache(tmp_path, file_present=file_present)
    before = {path.name: path.read_bytes() for path in assets.iterdir()}

    result = subprocess.run(
        ["bash", str(script)], env=env, text=True, capture_output=True, check=False
    )

    assert result.returncode == 1
    assert "is missing or stale" in result.stderr
    assert {path.name: path.read_bytes() for path in assets.iterdir()} == before


@pytest.mark.parametrize("file_present", [False, True])
def test_stale_offline_asset_cache_falls_back_to_placeholders(
    tmp_path: Path, file_present: bool
) -> None:
    script, env, assets = make_stale_asset_cache(tmp_path, file_present=file_present)
    node = tmp_path / "bin" / "node"
    node.write_text("#!/usr/bin/env bash\nprintf 'placeholder-%s' \"$ASSET_NAME\" > \"$3\"\n")
    node.chmod(0o755)

    result = subprocess.run(
        ["bash", str(script)],
        env={**env, "SYNC_ASSETS_ALLOW_PLACEHOLDER": "1"},
        text=True,
        capture_output=True,
        check=False,
    )

    assert result.returncode == 0, result.stderr
    assert {name: (assets / name).read_text() for name in WEBSITE_ASSET_NAMES} == {
        name: f"placeholder-{name}" for name in WEBSITE_ASSET_NAMES
    }
    assert (assets / ".website-assets.placeholder").is_file()
    assert not (assets / ".website-assets.synced").exists()


def test_offline_asset_cache_copy_failure_rejects_cache(tmp_path: Path) -> None:
    script, env = make_offline_asset_tree(tmp_path, trusted=True)
    assets = script.parents[1] / "src" / "assets"
    before = {path.name: path.read_bytes() for path in assets.iterdir()}
    copy = tmp_path / "bin" / "cp"
    copy.write_text('#!/usr/bin/env bash\n[[ "$1" == src/assets/hero.png ]] && exit 1\nexit 0\n')
    copy.chmod(0o755)

    result = subprocess.run(
        ["bash", str(script)], env=env, text=True, capture_output=True, check=False
    )

    assert result.returncode == 1
    assert "is missing or stale" in result.stderr
    assert {path.name: path.read_bytes() for path in assets.iterdir()} == before


def test_fetched_asset_ref_is_authoritative_and_atomic(tmp_path: Path) -> None:
    website = tmp_path / "website"
    scripts = website / "scripts"
    assets = website / "src" / "assets"
    fake_bin = tmp_path / "bin"
    scripts.mkdir(parents=True)
    assets.mkdir(parents=True)
    fake_bin.mkdir()
    shutil.copy2(ROOT / "website" / "scripts" / "sync-assets.sh", scripts)
    originals = {}
    for asset_name in WEBSITE_ASSET_NAMES:
        content = f"original-{asset_name}".encode()
        originals[asset_name] = content
        (assets / asset_name).write_bytes(content)

    git = fake_bin / "git"
    git.write_text(
        "#!/usr/bin/env bash\n"
        "case \"$1\" in\n"
        "  fetch) exit 0 ;;\n"
        "  cat-file)\n"
        "    [[ \"$3\" == \"FETCH_HEAD:guide-worktree-changes.png\" ]] && exit 1\n"
        "    exit 0\n"
        "    ;;\n"
        "  show) printf 'fetched-%s' \"${2#*:}\"; exit 0 ;;\n"
        "esac\n"
        "exit 1\n"
    )
    git.chmod(0o755)
    curl_marker = tmp_path / "curl-called"
    curl = fake_bin / "curl"
    curl.write_text(
        "#!/usr/bin/env bash\n"
        "touch \"$CURL_MARKER\"\n"
        "exit 0\n"
    )
    curl.chmod(0o755)
    env = {
        **os.environ,
        "PATH": f"{fake_bin}{os.pathsep}{os.environ['PATH']}",
        "CURL_MARKER": str(curl_marker),
    }

    result = subprocess.run(
        ["bash", str(scripts / "sync-assets.sh")],
        env=env,
        text=True,
        capture_output=True,
        check=False,
    )

    assert result.returncode != 0
    assert "fetched website-assets is incomplete" in result.stderr
    assert not curl_marker.exists()
    assert {
        asset_name: (assets / asset_name).read_bytes()
        for asset_name in WEBSITE_ASSET_NAMES
    } == originals


def test_interrupted_asset_publication_invalidates_generation(
    tmp_path: Path,
) -> None:
    website = tmp_path / "website"
    scripts = website / "scripts"
    assets = website / "src" / "assets"
    fake_bin = tmp_path / "bin"
    scripts.mkdir(parents=True)
    assets.mkdir(parents=True)
    fake_bin.mkdir()
    shutil.copy2(ROOT / "website" / "scripts" / "sync-assets.sh", scripts)

    manifest = []
    for asset_name in WEBSITE_ASSET_NAMES:
        asset = assets / asset_name
        asset.write_bytes(f"original-{asset_name}".encode())
        digest = hashlib.sha256(asset.read_bytes()).hexdigest()
        manifest.append(f"{digest}  src/assets/{asset_name}\n")
    generation = assets / ".website-assets.synced"
    generation.write_text("".join(manifest))

    git = fake_bin / "git"
    git.write_text(
        "#!/usr/bin/env bash\n"
        "case \"$1\" in\n"
        "  fetch|cat-file) exit 0 ;;\n"
        "  show) printf 'fetched-%s' \"${2#*:}\"; exit 0 ;;\n"
        "esac\n"
        "exit 1\n"
    )
    git.chmod(0o755)
    move_count = tmp_path / "move-count"
    move = fake_bin / "mv"
    move.write_text(
        "#!/usr/bin/env bash\n"
        "count=$(cat \"$MOVE_COUNT\" 2>/dev/null || printf 0)\n"
        "count=$((count + 1))\n"
        "printf '%s' \"$count\" > \"$MOVE_COUNT\"\n"
        "[[ \"$count\" -eq 4 ]] && exit 1\n"
        "exec /bin/mv \"$@\"\n"
    )
    move.chmod(0o755)
    env = {
        **os.environ,
        "PATH": f"{fake_bin}{os.pathsep}{os.environ['PATH']}",
        "MOVE_COUNT": str(move_count),
    }

    result = subprocess.run(
        ["bash", str(scripts / "sync-assets.sh")],
        env=env,
        text=True,
        capture_output=True,
        check=False,
    )

    assert result.returncode != 0
    assert not generation.exists()
