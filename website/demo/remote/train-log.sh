#!/usr/bin/env bash
step=48210
loss=0.4137
while true; do
  loss=$(awk -v l="$loss" 'BEGIN { printf "%.4f", l * 0.99993 }')
  printf 'step %d | loss %s | lr 2.4e-5 | 8.1k tok/s | eta 3h12m\n' \
    "$step" "$loss" >> /var/log/demo/train.log
  step=$((step + 10))
  sleep 3
done
