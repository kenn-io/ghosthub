#!/bin/sh
# Screenshots the Linux Rust app in a container. See docs/rust-port.md.
# Usage: tools/rust_capture/run.sh SCENARIO OUTPUT_DIR
set -eu

test "$#" -eq 2 || { echo "usage: $0 SCENARIO OUTPUT_DIR" >&2; exit 2; }
command -v docker >/dev/null || { echo "Docker is required" >&2; exit 2; }
repo=$(cd "$(dirname "$0")/../.." && pwd -P)
scenario=$(cd "$(dirname "$1")" && pwd -P)/$(basename "$1")
test -f "$scenario" || { echo "no scenario at $1" >&2; exit 2; }
mkdir -p "$2"
output=$(cd "$2" && pwd -P)

case $(uname -m) in
  x86_64 | amd64) variant=linux-amd64 ;;
  arm64 | aarch64) variant=linux-arm64 ;;
  *) echo "unsupported architecture $(uname -m)" >&2; exit 2 ;;
esac
variants=${KWT_VARIANTS_DIR:-$repo/.build/kwt/variants}
test -x "$variants/$variant/kwt" ||
  { echo "no kwt helpers in $variants; run make bootstrap-kwt-variants" >&2; exit 2; }
variants=$(cd "$variants" && pwd -P)

toolchain=$(sed -n 's/^channel = "\(.*\)"/\1/p' "$repo/rust/rust-toolchain.toml")
image=ghosthub-rust-capture:$toolchain
docker build --build-arg "RUST_TOOLCHAIN=$toolchain" --tag "$image" \
  "$repo/tools/rust_capture"

# Cargo's output lives in a volume on the container's own filesystem: it is
# faster than a bind mount, and Docker Desktop's macOS file sharing once lost
# a freshly written dependency during a cold build.
cache=ghosthub-rust-capture-cache
docker volume create "$cache" >/dev/null
docker run --rm --volume "$cache:/cache" "$image" chown "$(id -u):$(id -g)" /cache

# Cargo decides what to rebuild from file times and hashes workspace crates
# by their place in the workspace, so two checkouts sharing a build directory
# reuse each other's stale output. capture.sh gives each checkout its own.
docker run --rm --init --user "$(id -u):$(id -g)" \
  --volume "$repo:$repo" \
  --volume "$variants:$variants:ro" \
  --volume "$cache:/cache" \
  --volume "$(dirname "$scenario"):/scenario:ro" \
  --volume "$output:/output" \
  --env "CAPTURE_REPO=$repo" \
  --env "GHOSTHUB_KWT_BUNDLE=$variants/$variant/kwt" \
  --env "GHOSTHUB_KWT_VARIANTS_DIR=$variants" \
  "$image" bash "$repo/tools/rust_capture/capture.sh" \
  "/scenario/$(basename "$scenario")" /output
