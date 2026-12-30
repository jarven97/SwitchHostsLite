#!/usr/bin/env bash
# Stage and package a SwitchHosts Lite Debian (.deb) installer for Linux amd64/arm64.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
source "$ROOT/scripts/release-common.sh"
cd "$ROOT"

usage() {
  cat <<'EOF'
Usage: scripts/package-linux-deb.sh [--bin PATH] [--out DIR] [--target TRIPLE]
                                    [--release|--debug] [--version]

Default output: dist/switchhost-lite_<version>_linux_<amd64|arm64>.deb
Set DPKG_DEB to override the dpkg-deb executable.
EOF
}

BIN_NAME="switch-hosts-lite"
PKG_NAME="switchhost-lite"
BIN=""
OUT_DIR="$ROOT/dist"
BUILD_RELEASE=1
TARGET=""
TARGET_EXPLICIT=0
PRINT_VERSION=0
while [[ $# -gt 0 ]]; do
  case "$1" in
    --bin) BIN="${2:?--bin requires a path}"; shift 2 ;;
    --out) OUT_DIR="${2:?--out requires a directory}"; shift 2 ;;
    --target) TARGET="${2:?--target requires a value}"; TARGET_EXPLICIT=1; shift 2 ;;
    --release) BUILD_RELEASE=1; shift ;;
    --debug) BUILD_RELEASE=0; shift ;;
    --version) PRINT_VERSION=1; shift ;;
    -h|--help) usage; exit 0 ;;
    *) echo "unknown argument: $1" >&2; usage >&2; exit 2 ;;
  esac
done

VERSION="$(package_version)"
if [[ "$PRINT_VERSION" -eq 1 ]]; then
  printf '%s\n' "$VERSION"
  exit 0
fi

case "$TARGET" in
  "") ;;
  x86_64-unknown-linux-gnu|aarch64-unknown-linux-gnu) ;;
  *) echo "unsupported Linux target: $TARGET" >&2; exit 1 ;;
esac

host_triple() {
  rustc -vV 2>/dev/null | python3 -c 'import sys; print(next((l[6:].strip() for l in sys.stdin if l.startswith("host:")), ""))'
}

elf_target() {
  python3 - "$1" <<'PY'
import struct, sys
with open(sys.argv[1], "rb") as f:
    header = f.read(20)
    if len(header) < 20 or header[:4] != b"\x7fELF":
        raise SystemExit(1)
    ei_class = header[4]
    ei_data = header[5]
    if ei_class != 2 or ei_data not in (1, 2):
        raise SystemExit(1)
    endian = "<" if ei_data == 1 else ">"
    machine = struct.unpack_from(f"{endian}H", header, 18)[0]
    triple = {62: "x86_64-unknown-linux-gnu", 183: "aarch64-unknown-linux-gnu"}.get(machine, "")
    if not triple:
        raise SystemExit(1)
    print(triple)
PY
}

deb_version() {
  # Map SemVer pre-release hyphen to Debian tilde so 0.0.6~beta.1 sorts before 0.0.6.
  printf '%s' "$1" | sed 's/-/~/; s/+/./g'
}

deb_arch_for_target() {
  case "$1" in
    x86_64-unknown-linux-gnu) printf 'amd64\n' ;;
    aarch64-unknown-linux-gnu) printf 'arm64\n' ;;
    *) echo "unsupported Linux target: $1" >&2; return 1 ;;
  esac
}

find_dpkg_deb() {
  if [[ -n "${DPKG_DEB:-}" && -x "$DPKG_DEB" ]]; then
    printf '%s\n' "$DPKG_DEB"
    return 0
  fi
  if command -v dpkg-deb >/dev/null 2>&1; then
    command -v dpkg-deb
    return 0
  fi
  return 1
}

if [[ -z "$BIN" ]]; then
  if [[ -z "$TARGET" ]]; then
    TARGET="$(host_triple)"
  fi
  TARGET_DIR="$(cargo_target_dir)"
  PROFILE_DIR="release"
  extra=(--locked)
  if [[ "$BUILD_RELEASE" -eq 1 ]]; then
    extra+=(--release)
  else
    PROFILE_DIR="debug"
  fi
  if [[ "$TARGET" == "$(host_triple)" ]]; then
    candidate="$TARGET_DIR/$PROFILE_DIR/$BIN_NAME"
  else
    candidate="$TARGET_DIR/$TARGET/$PROFILE_DIR/$BIN_NAME"
    extra+=(--target "$TARGET")
  fi
  if [[ ! -f "$candidate" ]]; then
    cargo build "${extra[@]}"
  fi
  BIN="$candidate"
fi

[[ -f "$BIN" ]] || { echo "not a Linux executable: $BIN" >&2; exit 1; }
ELF_TARGET="$(elf_target "$BIN")" || { echo "not a 64-bit Linux ELF executable (x86_64/aarch64): $BIN" >&2; exit 1; }
if [[ "$TARGET_EXPLICIT" -eq 1 && "$ELF_TARGET" != "$TARGET" ]]; then
  echo "binary architecture $ELF_TARGET does not match requested target $TARGET" >&2
  exit 1
fi
TARGET="$ELF_TARGET"
DEB_ARCH="$(deb_arch_for_target "$TARGET")"
DEB_VERSION="$(deb_version "$VERSION")"

DPKG_BIN="$(find_dpkg_deb)" || { echo "error: dpkg-deb not found; install dpkg or set DPKG_DEB" >&2; exit 1; }

BIN="$(cd "$(dirname "$BIN")" && pwd)/$(basename "$BIN")"
ICON="$ROOT/assets/icon.svg"
LICENSE="$ROOT/LICENSE"
[[ -s "$ICON" && -s "$LICENSE" ]] || { echo "missing assets/icon.svg or LICENSE" >&2; exit 1; }

mkdir -p "$OUT_DIR"
OUT_DIR="$(cd "$OUT_DIR" && pwd)"
DEB_NAME="${PKG_NAME}_${VERSION}_linux_${DEB_ARCH}.deb"
OUT_DEB="$OUT_DIR/$DEB_NAME"
WORK="$(mktemp -d "$OUT_DIR/.switchhost-lite-deb.XXXXXX")"
cleanup() {
  rm -rf "$WORK" || true
}
trap cleanup EXIT

STAGE="$WORK/pkg"
mkdir -p \
  "$STAGE/DEBIAN" \
  "$STAGE/usr/bin" \
  "$STAGE/usr/share/applications" \
  "$STAGE/usr/share/icons/hicolor/scalable/apps" \
  "$STAGE/usr/share/doc/$PKG_NAME"
find "$STAGE" -type d -exec chmod 0755 {} +

cp "$BIN" "$STAGE/usr/bin/$BIN_NAME"
chmod 0755 "$STAGE/usr/bin/$BIN_NAME"
cp "$ICON" "$STAGE/usr/share/icons/hicolor/scalable/apps/$BIN_NAME.svg"
chmod 0644 "$STAGE/usr/share/icons/hicolor/scalable/apps/$BIN_NAME.svg"
cp "$LICENSE" "$STAGE/usr/share/doc/$PKG_NAME/copyright"
chmod 0644 "$STAGE/usr/share/doc/$PKG_NAME/copyright"

cat > "$STAGE/usr/share/applications/$BIN_NAME.desktop" <<'DESKTOP'
[Desktop Entry]
Type=Application
Version=1.0
Name=SwitchHosts Lite
Comment=A lightweight hosts switcher inspired by SwitchHosts
Exec=/usr/bin/switch-hosts-lite
Icon=switch-hosts-lite
Terminal=false
Categories=Network;Utility;
StartupWMClass=switch-hosts-lite
DESKTOP
chmod 0644 "$STAGE/usr/share/applications/$BIN_NAME.desktop"

INSTALLED_SIZE="$(du -sk "$STAGE/usr" | awk '{print $1}')"
cat > "$STAGE/DEBIAN/control" <<CONTROL
Package: $PKG_NAME
Version: $DEB_VERSION
Section: net
Priority: optional
Architecture: $DEB_ARCH
Installed-Size: $INSTALLED_SIZE
Maintainer: jarven <1491180173@qq.com>
Homepage: https://github.com/jarven97/SwitchHostsLite
Depends: libc6, libfontconfig1, libfreetype6, libxkbcommon0, libxkbcommon-x11-0, libwayland-client0, libxcb1, libx11-6, libx11-xcb1, libvulkan1 | libegl1 | libgl1, curl, pkexec | policykit-1
Recommends: xdg-desktop-portal, xdg-utils
Description: Lightweight hosts switcher inspired by SwitchHosts
 SwitchHosts Lite is a native desktop application for managing and switching
 system and browser-scoped hosts files.
CONTROL
chmod 0644 "$STAGE/DEBIAN/control"

TEMP_DEB="$WORK/$DEB_NAME"
"$DPKG_BIN" --root-owner-group --build "$STAGE" "$TEMP_DEB"
[[ -s "$TEMP_DEB" ]] || { echo "dpkg-deb did not produce a non-empty package" >&2; exit 1; }
mv -f "$TEMP_DEB" "$OUT_DEB"
echo "deb      $OUT_DEB"
