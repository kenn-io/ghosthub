# shellcheck shell=bash
# A private Rex server for the demo. It listens on a socket inside the demo
# scratch directory and keeps its state there, so the user's own Rex server and
# sessions never appear. The faux kwt sends `kwt rex` commands to the packaged
# kwt with REX_SERVER pointing here while the socket exists.

demo_rex_socket() { printf '%s/rex/rex.sock' "$1"; }

# Runs rex against the demo server only. --server keeps `rex server stop` and
# every other command off the user's own server, and --autostart=false keeps
# rex from starting one.
demo_rex() {
  local scratch="$1"
  shift
  "$GHOSTHUB_DEMO_REX_BINARY" --server "unix://$(demo_rex_socket "$scratch")" \
    --autostart=false "$@"
}

demo_start_rex() {
  local scratch="$1"
  local root="$scratch/rex"
  local socket
  socket="$(demo_rex_socket "$scratch")"
  [[ -x "${GHOSTHUB_DEMO_REX_BINARY:-}" ]] || {
    echo "error: set GHOSTHUB_DEMO_REX_BINARY to the rex command from Rex Server" >&2
    return 1
  }
  demo_stop_rex "$scratch" || return 1
  mkdir -p "$root"/{state,data,config,work}
  chmod 700 "$root"
  (
    cd "$root/work" || exit 1
    # Rex shortens pane directories under HOME to ~, which needs the resolved
    # path (/tmp is a symlink on macOS).
    HOME="$(cd "$scratch/home" && pwd -P)" SHELL=/bin/sh ZDOTDIR="$root" \
      XDG_DATA_HOME="$root/data" XDG_DATA_DIRS="$root/data" \
      XDG_CONFIG_HOME="$root/config" \
      exec "$GHOSTHUB_DEMO_REX_BINARY" server run --listen "unix://$socket" \
        --state-dir "$root/state" --restore=false
  ) >"$root/server.log" 2>&1 &
  echo "$!" >"$root/server.pid"
  for _ in $(seq 1 50); do
    [[ -S "$socket" ]] && break
    sleep 0.2
  done
  [[ -S "$socket" ]] || {
    echo "error: the demo Rex server did not start; see $root/server.log" >&2
    return 1
  }
  demo_populate_rex "$scratch"
}

# A pane's program: print the given history, then wait at a shell prompt that
# shows no host or user name.
demo_rex_pane() {
  printf "printf '%s'; exec /usr/bin/env PS1='\$ ' /bin/zsh -f" "$1"
}

demo_populate_rex() {
  local scratch="$1"
  local work="$scratch/home/code/api"
  local created server_pane
  mkdir -p "$work"

  created="$(demo_rex "$scratch" new api-dev --window server --json --shell=none -c "$work" -- \
    /bin/sh -c "$(demo_rex_pane '$ make dev\napi: listening on http://127.0.0.1:8080\napi: GET /v1/sessions 200 4ms\napi: GET /v1/sessions/s-42/messages 200 11ms\napi: POST /v1/search 200 38ms\n')")" || return 1
  server_pane="$(plutil -extract initial_windows.0.block_ids.0 raw -o - - <<<"$created")" || {
    echo "error: could not read the demo Rex pane ID" >&2
    return 1
  }
  demo_rex "$scratch" split -b "$server_pane" --split=right --focus=false \
    --shell=none -c "$work" -- /bin/sh -c "$(demo_rex_pane '$ go test ./...\nok  \texample.com/api/handlers\t0.412s\nok  \texample.com/api/search\t1.087s\nok  \texample.com/api/store\t0.236s\n')" \
    >/dev/null || return 1
  # The agent tab reports a pending permission request through an OSC 7501
  # Program Status record, which Ghosthub shows as a badge on the row.
  demo_rex "$scratch" window new agent -s api-dev --focus=false --shell=none -c "$work" -- \
    /bin/sh -c "printf '\033]7501;id=kwt:state=blocked:kind=permission:app=claude-code\033\\\\'; $(demo_rex_pane 'Claude Code wants to run: make migrate\n\n  1. Yes\n  2. No, tell Claude what to do differently\n')" \
    >/dev/null || return 1
  demo_rex "$scratch" window new logs -s api-dev --focus=false --shell=none -c "$work" -- \
    /bin/sh -c "$(demo_rex_pane '$ tail -n 2 api.log\n12:04:51 api: POST /v1/search 200 38ms\n12:04:53 api: GET /v1/sessions 200 3ms\n')" >/dev/null || return 1
  demo_rex "$scratch" new nightly-evals --shell=none -c "$work" -- \
    /bin/sh -c "$(demo_rex_pane '$ make evals\neval: 240 of 240 cases complete\n')" >/dev/null || return 1
}

# Stops the demo server through its own socket, then by recorded PID if it is
# still the demo's rex process.
demo_stop_rex() {
  local scratch="$1"
  local root="$scratch/rex"
  local socket pid args
  socket="$(demo_rex_socket "$scratch")"
  if [[ -S "$socket" && -x "${GHOSTHUB_DEMO_REX_BINARY:-}" ]]; then
    demo_rex "$scratch" server stop >/dev/null 2>&1 || true
  fi
  if [[ -f "$root/server.pid" ]]; then
    pid="$(cat "$root/server.pid")"
    args="$(ps -ww -p "$pid" -o args= 2>/dev/null)" || args=''
    # Compare the whole argument literally, so a look-alike path never matches.
    if [[ " $args " == *" --state-dir $root/state "* ]]; then
      kill "$pid" 2>/dev/null || true
      for _ in $(seq 1 50); do
        kill -0 "$pid" 2>/dev/null || break
        sleep 0.1
      done
      if kill -0 "$pid" 2>/dev/null; then
        echo "error: the demo Rex server ($pid) did not stop" >&2
        return 1
      fi
    fi
    rm -f "$root/server.pid"
  fi
  rm -f "$socket"
}
