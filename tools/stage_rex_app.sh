#!/usr/bin/env bash
# Copies the signed Rex server out of the disk image that mise installed, and
# prints the path of its command. Usage: mise run stage-rex-app DIRECTORY
set -euo pipefail

destination=${1:?usage: mise run stage-rex-app DIRECTORY}
disk_image="$(mise where http:rex-app)/Rex.dmg"
mount_point="$(mktemp -d "${TMPDIR:-/tmp}/rex-app.XXXXXX")"
cleanup() {
  hdiutil detach "$mount_point" -quiet 2>/dev/null || true
  # Fails while the image is mounted. The copy may still be good, so only warn.
  rmdir "$mount_point" 2>/dev/null ||
    printf 'warning: the Rex disk image is still mounted; run: hdiutil detach %q\n' "$mount_point" >&2
}
trap cleanup EXIT

hdiutil attach -readonly -nobrowse -mountpoint "$mount_point" "$disk_image" >/dev/null
mkdir -p "$destination"
# Copy the whole signed Rex Server.rex bundle so macOS code signing stays valid.
ditto "$mount_point/Rex.app/Contents/Helpers/Rex Server.rex" "$destination/Rex Server.rex"
binary="$destination/Rex Server.rex/Contents/MacOS/rex"
test -x "$binary"
printf '%s\n' "$binary"
