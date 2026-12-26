#!/usr/bin/env bash
i=1180
while true; do
  ms=$((28 + RANDOM % 90))
  tok=$((140 + RANDOM % 700))
  printf 'INFO %s   200 POST /v1/completions  req=%d  tokens=%d  %dms\n' \
    "$(date -u '+%H:%M:%S')" "$i" "$tok" "$ms" >> /var/log/demo/serve.log
  i=$((i + 1))
  sleep 2
done
