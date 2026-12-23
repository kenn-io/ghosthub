#!/usr/bin/env bash
# Container entrypoint: authorize the host user's key, start sshd, and stage
# raw tmux sessions that look like a busy remote GPU box.
set -euo pipefail

if [[ -n "${AUTHORIZED_KEYS:-}" ]]; then
  mkdir -p /home/demo/.ssh
  printf '%s\n' "$AUTHORIZED_KEYS" > /home/demo/.ssh/authorized_keys
  chmod 700 /home/demo/.ssh
  chmod 600 /home/demo/.ssh/authorized_keys
fi

nohup /usr/local/bin/serve-log.sh >/dev/null 2>&1 &
nohup /usr/local/bin/train-log.sh >/dev/null 2>&1 &
sleep 1
tmux new-session -d -s vllm-serve \
  "tail -n 40 -f /var/log/demo/serve.log"
tmux new-session -d -s train-rl \
  "tail -n 40 -f /var/log/demo/train.log"

exec /usr/sbin/sshd -D -e
