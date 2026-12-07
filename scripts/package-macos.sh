#!/usr/bin/env bash
# Produce SwitchHostsLite-<version>-macos-<arch>.{zip,dmg} with an /Applications symlink.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
source "$ROOT/scripts/release-common.sh"
cd "$ROOT"

usage() {
  cat <<'EOF'
Usage: scripts/package-macos.sh [--app PATH] [--out DIR] [--name NAME]
                                [--bundle] [--release] [--target TRIPLE] [--version]

Missing signing secrets are not fatal: the ad-hoc bundle is packaged unchanged.
Optional secrets: MACOS_CERTIFICATE, MACOS_CERTIFICATE_PASSWORD, MACOS_SIGNING_IDENTITY,
APPLE_ID, APPLE_TEAM_ID, APPLE_APP_PASSWORD.
EOF
}

APP_NAME="SwitchHosts Lite"
BIN_NAME="switch-hosts-lite"
APP=""
OUT_DIR="$ROOT/out"
NAME=""
DO_BUNDLE=0
BUILD_RELEASE=0
TARGET=""
PRINT_VERSION=0
while [[ $# -gt 0 ]]; do
  case "$1" in
    --app) APP="${2:?--app requires a path}"; shift 2 ;;
    --out) OUT_DIR="${2:?--out requires a directory}"; shift 2 ;;
    --name) NAME="${2:?--name requires a value}"; shift 2 ;;
    --bundle) DO_BUNDLE=1; shift ;;
    --release) BUILD_RELEASE=1; shift ;;
    --target) TARGET="${2:?--target requires a value}"; shift 2 ;;
    --version) PRINT_VERSION=1; shift ;;
    -h|--help) usage; exit 0 ;;
    *) echo "unknown argument: $1" >&2; usage >&2; exit 1 ;;
  esac
done

VERSION="$(package_version)"
if [[ "$PRINT_VERSION" -eq 1 ]]; then
  printf '%s\n' "$VERSION"
  exit 0
fi
[[ "$(uname -s)" == Darwin ]] || { echo "package-macos.sh requires macOS" >&2; exit 1; }
APP="${APP:-$ROOT/dist/$APP_NAME.app}"
if [[ "$DO_BUNDLE" -eq 1 ]]; then
  mkdir -p "$(dirname "$APP")"
  args=(--out "$(cd "$(dirname "$APP")" && pwd)")
  if [[ -n "$TARGET" ]]; then args+=(--target "$TARGET")
  elif [[ "$BUILD_RELEASE" -eq 1 ]]; then args+=(--release)
  fi
  "$ROOT/scripts/bundle-macos.sh" "${args[@]}"
fi
[[ -d "$APP" ]] || { echo "missing $APP; run bundle-macos.sh or pass --bundle" >&2; exit 1; }
APP="$(cd "$APP" && pwd)"
if [[ -z "$NAME" ]]; then
  ARCHS="$(lipo -archs "$APP/Contents/MacOS/$BIN_NAME")"
  case "$ARCHS" in
    arm64) NAME="SwitchHostsLite-$VERSION-macos-aarch64" ;;
    x86_64) NAME="SwitchHostsLite-$VERSION-macos-x86_64" ;;
    *) echo "cannot infer a single architecture from: $ARCHS; pass --name" >&2; exit 1 ;;
  esac
fi
validate_basename "$NAME"
mkdir -p "$OUT_DIR"
OUT_DIR="$(cd "$OUT_DIR" && pwd)"
WORK="$(mktemp -d "${TMPDIR:-/tmp}/switchhostslite-pkg.XXXXXX")"
PUBLISH="$(mktemp -d "$OUT_DIR/.switchhostslite-publish.XXXXXX")"
KEYCHAIN=""
ORIG_KEYCHAIN=""
ZIP_PREVIOUS=""
DMG_PREVIOUS=""
ZIP_PUBLISHED=0
DMG_PUBLISHED=0
COMPLETE=0
RESTORE_FAILED=0
SIGN_STATUS="ad-hoc"

restore_artifact() {
  local target="$1" previous="$2" published="$3"
  if [[ -n "$previous" ]]; then
    if [[ "$published" -eq 1 ]]; then
      if ! rm -f "$target"; then RESTORE_FAILED=1; return; fi
    fi
    if ! mv "$previous" "$target"; then RESTORE_FAILED=1; fi
  elif [[ "$published" -eq 1 ]] && ! rm -f "$target"; then
    RESTORE_FAILED=1
  fi
}

cleanup() {
  if [[ -n "$ORIG_KEYCHAIN" ]]; then security default-keychain -s "$ORIG_KEYCHAIN" >/dev/null 2>&1 || true; fi
  if [[ -n "$KEYCHAIN" ]]; then security delete-keychain "$KEYCHAIN" >/dev/null 2>&1 || true; fi
  if [[ "$COMPLETE" -eq 0 ]]; then
    restore_artifact "$OUT_DIR/$NAME.zip" "$ZIP_PREVIOUS" "$ZIP_PUBLISHED"
    restore_artifact "$OUT_DIR/$NAME.dmg" "$DMG_PREVIOUS" "$DMG_PUBLISHED"
  fi
  if [[ "$RESTORE_FAILED" -eq 0 ]]; then
    rm -rf "$WORK" "$PUBLISH" || true
  else
    echo "artifact rollback incomplete; backups preserved in $PUBLISH" >&2
  fi
}
trap cleanup EXIT

STAGED="$WORK/$APP_NAME.app"
ditto "$APP" "$STAGED"

secret_set() { [[ -n "${!1:-}" ]]; }
if secret_set MACOS_CERTIFICATE && secret_set MACOS_CERTIFICATE_PASSWORD && secret_set MACOS_SIGNING_IDENTITY; then
  ORIG_KEYCHAIN="$(security default-keychain 2>/dev/null | tr -d ' "')"
  KEYCHAIN="$WORK/build.keychain"
  security create-keychain -p ci "$KEYCHAIN"
  security default-keychain -s "$KEYCHAIN"
  security unlock-keychain -p ci "$KEYCHAIN"
  printf '%s' "$MACOS_CERTIFICATE" | base64 --decode > "$WORK/cert.p12"
  security import "$WORK/cert.p12" -k "$KEYCHAIN" -P "$MACOS_CERTIFICATE_PASSWORD" -T /usr/bin/codesign
  security set-key-partition-list -S apple-tool:,apple: -s -k ci "$KEYCHAIN"
  rm -f "$WORK/cert.p12"
  codesign --force --deep --options runtime --timestamp -s "$MACOS_SIGNING_IDENTITY" "$STAGED"
  SIGN_STATUS="Developer ID"
  if secret_set APPLE_ID && secret_set APPLE_TEAM_ID && secret_set APPLE_APP_PASSWORD; then
    ditto -c -k --keepParent "$STAGED" "$WORK/notarize.zip"
    xcrun notarytool submit "$WORK/notarize.zip" --apple-id "$APPLE_ID" --team-id "$APPLE_TEAM_ID" \
      --password "$APPLE_APP_PASSWORD" --wait
    xcrun stapler staple "$STAGED"
    SIGN_STATUS="Developer ID, notarized, stapled"
  else
    echo "skip notarize: Apple credentials are incomplete" >&2
  fi
else
  echo "skip Developer ID signing: credentials are incomplete; packaging the ad-hoc signature" >&2
fi

ZIP="$OUT_DIR/$NAME.zip"
DMG="$OUT_DIR/$NAME.dmg"
ZIP_TMP="$PUBLISH/$NAME.zip"
DMG_TMP="$PUBLISH/$NAME.dmg"
ditto -c -k --zlibCompressionLevel 9 --keepParent "$STAGED" "$ZIP_TMP"
mkdir -p "$WORK/dmg"
ditto "$STAGED" "$WORK/dmg/$APP_NAME.app"
ln -s /Applications "$WORK/dmg/Applications"
DMG_SIZE_MB="$(python3 -c '
import os, sys
total = 0
for root, _, files in os.walk(sys.argv[1]):
    for name in files:
        path = os.path.join(root, name)
        if not os.path.islink(path):
            total += os.path.getsize(path)
print((total + 1024 * 1024 - 1) // (1024 * 1024) + 64)
' "$WORK/dmg")"
for attempt in 1 2 3 4 5; do
  if hdiutil create -size "${DMG_SIZE_MB}m" -volname "$APP_NAME" -srcfolder "$WORK/dmg" -fs HFS+ -ov -format ULMO "$DMG_TMP"; then
    break
  fi
  if [[ "$attempt" -eq 5 ]]; then echo "hdiutil failed after five attempts" >&2; exit 1; fi
  sleep 5
done
[[ -s "$ZIP_TMP" && -s "$DMG_TMP" ]] || { echo "packaging produced an empty artifact" >&2; exit 1; }
if [[ -e "$ZIP" || -L "$ZIP" ]]; then ZIP_PREVIOUS="$PUBLISH/previous.zip"; mv "$ZIP" "$ZIP_PREVIOUS"; fi
if [[ -e "$DMG" || -L "$DMG" ]]; then DMG_PREVIOUS="$PUBLISH/previous.dmg"; mv "$DMG" "$DMG_PREVIOUS"; fi
mv "$ZIP_TMP" "$ZIP"; ZIP_PUBLISHED=1
mv "$DMG_TMP" "$DMG"; DMG_PUBLISHED=1
COMPLETE=1
echo "packaged $DMG"
echo "zip      $ZIP"
echo "sign     $SIGN_STATUS"
