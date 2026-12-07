# shellcheck shell=bash
# Example scenario: the main window with two synthetic tmux sessions.
# A scenario defines capture() and may define prepare(); see capture.sh.

prepare() {
  capture_tmux new-session -d -s api-server -x 120 -y 40 /bin/sh
  capture_tmux new-session -d -s docs-site -x 120 -y 40 /bin/sh
}

capture() {
  sleep 3
  shot sidebar
}
