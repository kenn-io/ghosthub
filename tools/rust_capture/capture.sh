#!/bin/bash
# Runs inside the capture container (see run.sh): builds the Linux app, starts
# it under Xvfb with disposable state, and runs a scenario that takes
# screenshots. Usage: capture.sh SCENARIO OUTPUT_DIR
set -euo pipefail

scenario=$1
output=$2
repo=${CAPTURE_REPO:?run this through run.sh}
cache=$repo/.build/rust-capture
mkdir -p "$cache" "$output"

# Python tooling caches stay in the repository's ignored .build directory.
# Cargo uses the /cache volume that run.sh mounts: downloaded crates are
# shared, and each checkout builds into its own directory.
checkout=$(printf '%s' "$repo" | sha256sum | cut -c1-16)
export HOME=/tmp/build-home CARGO_HOME=/cache/cargo CARGO_TARGET_DIR=/cache/target/$checkout \
  UV_CACHE_DIR=$cache/uv UV_PROJECT_ENVIRONMENT=$cache/venv UV_PYTHON_INSTALL_DIR=$cache/python
mkdir -p "$HOME"
cd "$repo"
uv run --frozen python tools/build_libghostty_vt.py --install-zig >/dev/null
(cd rust && cargo build --locked -p ghosthub-app)
app=$CARGO_TARGET_DIR/debug/ghosthub

# Everything the app and kwt touch lives in this root and the container's
# private /tmp, so tmux and kwt servers cannot reach the host.
CAPTURE_ROOT=$(mktemp -d /tmp/capture.XXXXXX)
CAPTURE_HOME=$CAPTURE_ROOT/home
CAPTURE_TMUX_DIR=$CAPTURE_ROOT/tmux
export CAPTURE_ROOT CAPTURE_HOME CAPTURE_TMUX_DIR
export GHOSTHUB_HOME=$CAPTURE_ROOT/ghosthub GHOSTHUB_CONFIG_HOME=$CAPTURE_ROOT/config \
  GHOSTHUB_STATE_HOME=$CAPTURE_ROOT/state KWT_HOME=$CAPTURE_ROOT/kwt \
  XDG_RUNTIME_DIR=$CAPTURE_ROOT/run
mkdir -p "$CAPTURE_HOME" "$GHOSTHUB_HOME" "$GHOSTHUB_CONFIG_HOME" "$GHOSTHUB_STATE_HOME" \
  "$KWT_HOME"
mkdir -m 700 "$CAPTURE_TMUX_DIR" "$XDG_RUNTIME_DIR"
printf '[local]\ntmux-binary = "/usr/bin/tmux"\nsocket-directory = "%s"\n' \
  "$CAPTURE_TMUX_DIR" > "$GHOSTHUB_CONFIG_HOME/config.toml"

# Runs tmux on the app's private server, for example to create sessions.
capture_tmux() { TMUX_TMPDIR=$CAPTURE_TMUX_DIR tmux -f /dev/null "$@"; }

app_pid=''
xvfb_pid=''
cleanup() {
  if declare -F scenario_cleanup >/dev/null; then scenario_cleanup || true; fi
  [ -n "$app_pid" ] && kill "$app_pid" 2>/dev/null || true
  capture_tmux kill-server 2>/dev/null || true
  [ -n "$xvfb_pid" ] && kill "$xvfb_pid" 2>/dev/null || true
  wait 2>/dev/null || true
}
trap cleanup EXIT

fail() {
  printf 'capture: %s\n' "$1" >&2
  if [ -s "$CAPTURE_ROOT/app.log" ]; then
    printf -- '--- app output\n' >&2
    tail -40 "$CAPTURE_ROOT/app.log" >&2
  fi
  exit 1
}

# Saves the screen as OUTPUT_DIR/NAME.png. Fails on a frame of one or two
# colors, which is what an app that never painted looks like.
shot() {
  local file=$output/$1.png
  ffmpeg -loglevel error -y -f x11grab -draw_mouse 0 -video_size 1280x800 -i :99 \
    -frames:v 1 "$file"
  local colors
  colors=$(identify -format %k "$file")
  [ "$colors" -gt 8 ] || fail "$1.png has only $colors colors; the window did not paint"
  printf 'capture: wrote %s\n' "$file"
}

# Waits until the window shows more than a blank frame.
wait_painted() {
  local probe=$CAPTURE_ROOT/probe.png
  for _ in $(seq 1 120); do
    ffmpeg -loglevel error -y -f x11grab -draw_mouse 0 -video_size 1280x800 -i :99 \
      -frames:v 1 "$probe"
    [ "$(identify -format %k "$probe")" -gt 8 ] && return 0
    sleep 0.5
  done
  fail "the window stayed blank for 60 seconds; check that Mesa's software Vulkan driver renders (see docs/rust-port.md)"
}

# Opens the Command Palette and runs the first command matching TEXT.
palette() {
  xdotool key --clearmodifiers ctrl+shift+p
  sleep 1
  xdotool type --delay 40 -- "$1"
  sleep 0.5
  xdotool key Return
}

# shellcheck source=/dev/null
. "$scenario"
declare -F capture >/dev/null || fail "$scenario does not define capture()"
if declare -F prepare >/dev/null; then prepare; fi

mkdir -m 1777 /tmp/.X11-unix 2>/dev/null || true
Xvfb :99 -screen 0 1280x800x24 -nolisten tcp >"$CAPTURE_ROOT/xvfb.log" 2>&1 &
xvfb_pid=$!
export DISPLAY=:99
for _ in $(seq 1 40); do xdpyinfo >/dev/null 2>&1 && break; sleep 0.25; done
xdpyinfo >/dev/null 2>&1 || fail "Xvfb did not start"

HOME=$CAPTURE_HOME "$app" >"$CAPTURE_ROOT/app.log" 2>&1 &
app_pid=$!
window=''
for _ in $(seq 1 120); do
  window=$(xdotool search --onlyvisible --name '^Ghosthub' 2>/dev/null | head -1 || true)
  [ -n "$window" ] && break
  kill -0 "$app_pid" 2>/dev/null || fail "the app exited before opening a window"
  sleep 0.5
done
[ -n "$window" ] || fail "no Ghosthub window appeared"
# Xvfb has no window manager, so place and focus the window directly.
xdotool windowmap "$window" windowmove "$window" 0 0 windowsize "$window" 1280 800 \
  windowfocus "$window"
export CAPTURE_WINDOW=$window
wait_painted

HOME=$CAPTURE_HOME capture
