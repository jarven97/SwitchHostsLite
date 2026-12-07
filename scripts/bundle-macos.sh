#!/usr/bin/env bash
# Build and ad-hoc sign "SwitchHosts Lite.app".
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
source "$ROOT/scripts/release-common.sh"
cd "$ROOT"

usage() {
  cat <<'EOF'
Usage: scripts/bundle-macos.sh [--bin PATH] [--out DIR] [--release] [--target TRIPLE]
                               [--version] [--bundle-version]

  --bin PATH        Use an existing switch-hosts-lite executable (default: existing debug, release, or cargo build).
  --out DIR         Parent of "SwitchHosts Lite.app" (default: dist).
  --release         Build or prefer the release profile.
  --target TRIPLE   aarch64-apple-darwin or x86_64-apple-darwin (builds release with --locked).
  --version         Print the package version from Cargo.toml.
  --bundle-version  Print the numeric three-part CFBundleVersion.
EOF
}

APP_NAME="SwitchHosts Lite"
BIN_NAME="switch-hosts-lite"
BUNDLE_ID="com.switchhostslite.app"

BIN=""
OUT_DIR="$ROOT/dist"
BUILD_RELEASE=0
TARGET=""
PRINT_VERSION=0
PRINT_BUNDLE_VERSION=0
while [[ $# -gt 0 ]]; do
  case "$1" in
    --bin) BIN="${2:?--bin requires a path}"; shift 2 ;;
    --out) OUT_DIR="${2:?--out requires a directory}"; shift 2 ;;
    --release) BUILD_RELEASE=1; shift ;;
    --target) TARGET="${2:?--target requires a value}"; shift 2 ;;
    --version) PRINT_VERSION=1; shift ;;
    --bundle-version) PRINT_BUNDLE_VERSION=1; shift ;;
    -h|--help) usage; exit 0 ;;
    *) echo "unknown argument: $1" >&2; usage >&2; exit 2 ;;
  esac
done

VERSION="$(package_version)"
if [[ "$PRINT_VERSION" -eq 1 ]]; then
  printf '%s\n' "$VERSION"
  exit 0
fi
BUNDLE_VERSION="$(bundle_build_version "$VERSION")"
if [[ "$PRINT_BUNDLE_VERSION" -eq 1 ]]; then
  printf '%s\n' "$BUNDLE_VERSION"
  exit 0
fi
if [[ "$(uname -s)" != Darwin ]]; then
  echo "scripts/bundle-macos.sh requires macOS" >&2
  exit 1
fi
case "$TARGET" in
  "") ;;
  aarch64-apple-darwin|x86_64-apple-darwin) ;;
  *) echo "unsupported macOS target: $TARGET" >&2; exit 1 ;;
esac

if [[ -z "$BIN" ]]; then
  TARGET_DIR="$(cargo_target_dir)"
  if [[ -n "$TARGET" ]]; then
    cargo build --release --locked --target "$TARGET"
    BIN="$TARGET_DIR/$TARGET/release/$BIN_NAME"
  elif [[ "$BUILD_RELEASE" -eq 1 ]]; then
    if [[ ! -x "$TARGET_DIR/release/$BIN_NAME" ]]; then
      cargo build --release --locked
    fi
    BIN="$TARGET_DIR/release/$BIN_NAME"
  elif [[ -x "$TARGET_DIR/debug/$BIN_NAME" ]]; then
    BIN="$TARGET_DIR/debug/$BIN_NAME"
  elif [[ -x "$TARGET_DIR/release/$BIN_NAME" ]]; then
    BIN="$TARGET_DIR/release/$BIN_NAME"
  else
    cargo build --locked
    BIN="$TARGET_DIR/debug/$BIN_NAME"
  fi
fi
if [[ ! -x "$BIN" ]]; then
  echo "not an executable binary: $BIN" >&2
  exit 1
fi
BIN="$(cd "$(dirname "$BIN")" && pwd)/$(basename "$BIN")"
ICON="$ROOT/assets/AppIcon.icns"
if [[ ! -s "$ICON" ]]; then
  echo "missing icon: $ICON" >&2
  exit 1
fi
if [[ -n "$TARGET" ]] && command -v lipo >/dev/null 2>&1; then
  case "$TARGET" in
    aarch64-apple-darwin) EXPECTED_ARCH="arm64" ;;
    x86_64-apple-darwin) EXPECTED_ARCH="x86_64" ;;
    *) EXPECTED_ARCH="${TARGET%%-*}" ;;
  esac
  case " $(lipo -archs "$BIN") " in
    *" $EXPECTED_ARCH "*) ;;
    *) echo "binary $BIN does not contain $EXPECTED_ARCH (found: $(lipo -archs "$BIN"))" >&2; exit 1 ;;
  esac
fi

mkdir -p "$OUT_DIR"
OUT_DIR="$(cd "$OUT_DIR" && pwd)"
APP="$OUT_DIR/$APP_NAME.app"
WORK="$(mktemp -d "$OUT_DIR/.SwitchHostsLite-build.XXXXXX")"
TEMP_APP="$WORK/$APP_NAME.app"
PREVIOUS=""
cleanup() {
  local status=$?
  if [[ -n "$PREVIOUS" && ! -e "$APP" && ! -L "$APP" ]]; then
    if ! mv "$PREVIOUS" "$APP"; then
      echo "could not restore $APP; previous bundle preserved in $PREVIOUS" >&2
    fi
  fi
  if [[ -z "$PREVIOUS" || ! -e "$PREVIOUS" ]]; then
    rm -rf "$WORK" || true
  else
    echo "previous bundle and build directory preserved: $WORK" >&2
  fi
  exit "$status"
}
trap cleanup EXIT

mkdir -p "$TEMP_APP/Contents/MacOS" "$TEMP_APP/Contents/Resources"
cat > "$TEMP_APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key>
    <string>en</string>
    <key>CFBundleName</key>
    <string>$APP_NAME</string>
    <key>CFBundleDisplayName</key>
    <string>$APP_NAME</string>
    <key>CFBundleIdentifier</key>
    <string>$BUNDLE_ID</string>
    <key>CFBundleExecutable</key>
    <string>$BIN_NAME</string>
    <key>CFBundleIconFile</key>
    <string>AppIcon</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleVersion</key>
    <string>$BUNDLE_VERSION</string>
    <key>CFBundleShortVersionString</key>
    <string>$VERSION</string>
    <key>LSMinimumSystemVersion</key>
    <string>11.0</string>
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>NSPrincipalClass</key>
    <string>NSApplication</string>
    <key>NSSupportsAutomaticGraphicsSwitching</key>
    <true/>
</dict>
</plist>
PLIST
printf 'APPL????' > "$TEMP_APP/Contents/PkgInfo"
cp "$BIN" "$TEMP_APP/Contents/MacOS/$BIN_NAME"
chmod +x "$TEMP_APP/Contents/MacOS/$BIN_NAME"
cp "$ICON" "$TEMP_APP/Contents/Resources/AppIcon.icns"
codesign --force --deep -s - "$TEMP_APP"
codesign --verify --deep --strict --verbose=2 "$TEMP_APP"
plutil -lint "$TEMP_APP/Contents/Info.plist" >/dev/null

if [[ -e "$APP" || -L "$APP" ]]; then
  PREVIOUS="$WORK/$APP_NAME.previous.app"
  mv "$APP" "$PREVIOUS"
fi
if ! mv "$TEMP_APP" "$APP"; then
  echo "could not publish $APP" >&2
  exit 1
fi
PREVIOUS=""
echo "Built $APP"
echo "binary $BIN"
