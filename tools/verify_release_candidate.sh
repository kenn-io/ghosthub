#!/bin/sh
# Verifies a downloaded Ghosthub release candidate the way a new user's Mac
# sees it: checksums, Gatekeeper on a quarantined DMG, the notarization
# ticket, the app signature and identity, its version, and the bundled kwt.
# Run it on a Mac that has never built Ghosthub. The ticket check needs Xcode
# or the Command Line Tools.
#
# Usage: verify_release_candidate.sh <artifact-directory> <version>
set -eu

if [ "$#" -ne 2 ]; then
    echo "usage: $0 <artifact-directory> <version>" >&2
    exit 64
fi
artifacts=$1
version=$2
dmg="Ghosthub_${version}_macos_arm64.dmg"
legacy_team_id=2YMZH84KR8
company_team_id=F5VF635APT
bundle_id=com.ghosthub

fail() {
    echo "FAIL: $*" >&2
    exit 1
}

cd "$artifacts"
[ -f "$dmg" ] || fail "$dmg is missing from $artifacts"

shasum -a 256 -c "$dmg.sha256" || fail "$dmg.sha256 does not match"
shasum -a 256 -c SHA256SUMS || fail "SHA256SUMS does not match"

# stapler ships with Xcode or the Command Line Tools. Without them the ticket
# check would fail and wrongly blame the candidate.
xcrun --find stapler >/dev/null 2>&1 \
    || fail "stapler is unavailable; install Xcode or the Command Line Tools"

# A browser download carries this attribute; Gatekeeper then evaluates the
# DMG and anything run from it as a new user's Mac would.
xattr -w com.apple.quarantine \
    "0081;$(printf '%x' "$(date +%s)");Safari;" "$dmg"

xcrun stapler validate "$dmg" || fail "the DMG has no valid notarization ticket"
spctl --assess --type open --context context:primary-signature -vv "$dmg" \
    2>&1 | tee /dev/stderr | grep -q "source=Notarized Developer ID" \
    || fail "Gatekeeper does not accept the DMG as notarized"

mountpoint=$(mktemp -d)
cleanup() {
    hdiutil detach -quiet "$mountpoint" 2>/dev/null || true
    rmdir "$mountpoint" 2>/dev/null || true
}
trap cleanup EXIT INT TERM
hdiutil attach -quiet -nobrowse -readonly -mountpoint "$mountpoint" "$dmg"
app="$mountpoint/Ghosthub.app"
[ -d "$app" ] || fail "the DMG does not contain Ghosthub.app"

codesign --verify --deep --strict -vv "$app" \
    || fail "Ghosthub.app fails strict code-signature verification"
spctl --assess --type execute -vv "$app" 2>&1 | tee /dev/stderr \
    | grep -q "source=Notarized Developer ID" \
    || fail "Gatekeeper does not accept Ghosthub.app as notarized"

# Pin the app and its Developer ID team before running anything from it.
# Accept both the legacy and company Apple Developer team IDs during the
# account transition. codesign evaluates the requirement against the signature
# and certificate chain, so a crafted signing identifier cannot imitate it the
# way it could imitate lines of `codesign -dv` output.
requirement="anchor apple generic and identifier \"$bundle_id\""
requirement="$requirement and (certificate leaf[subject.OU] = \"$legacy_team_id\""
requirement="$requirement or certificate leaf[subject.OU] = \"$company_team_id\")"
codesign --verify -R="$requirement" "$app" \
    || fail "Ghosthub.app is not $bundle_id signed by Developer ID team $legacy_team_id or $company_team_id"

plist="$app/Contents/Info.plist"
app_version=$(/usr/libexec/PlistBuddy -c "Print :CFBundleShortVersionString" "$plist")
[ "$app_version" = "$version" ] \
    || fail "the app reports version $app_version, expected $version"

"$app/Contents/Helpers/kwt" --version \
    || fail "the bundled kwt helper does not run"

echo "PASS: Ghosthub $version candidate verified"
