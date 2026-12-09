# shellcheck shell=bash
# T3 Code threads from a synthetic local T3 Code server: the sidebar, the
# T3 Thread Finder, the New T3 Thread dialog, and Settings -> T3 Code.
# Run: make rust-capture SCREENSHOT_DIR=/path CAPTURE_SCENARIO=tools/rust_capture/t3.sh

t3_server_pid=''

scenario_cleanup() {
  [ -n "$t3_server_pid" ] && kill "$t3_server_pid" 2>/dev/null || true
}

prepare() {
  capture_tmux new-session -d -s api-server -x 120 -y 40 /bin/sh
  local t3_home=$CAPTURE_HOME/.t3
  uv run --frozen python -I "$CAPTURE_REPO/tools/rust_capture/fake_t3_server.py" \
    "$t3_home" "$GHOSTHUB_STATE_HOME/t3-watchlist.json" >"$CAPTURE_ROOT/t3.log" 2>&1 &
  t3_server_pid=$!
  for _ in $(seq 1 40); do
    [ -s "$t3_home/userdata/server-runtime.json" ] && return 0
    sleep 0.25
  done
  fail "the synthetic T3 Code server did not start; see $CAPTURE_ROOT/t3.log"
}

capture() {
  # Discovery and pairing run after the first frame.
  sleep 4
  shot t3-sidebar

  xdotool key --clearmodifiers ctrl+shift+t
  sleep 1
  xdotool type --delay 40 -- search
  sleep 2
  shot t3-finder
  xdotool key Escape
  sleep 0.5

  palette "New T3 Thread"
  sleep 1.5
  shot t3-new-thread
  xdotool key Escape
  sleep 0.5

  palette "T3 Code Settings"
  sleep 1.5
  shot t3-settings
  xdotool key Escape
}
