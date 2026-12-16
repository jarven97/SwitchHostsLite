#!/usr/bin/env bash
# Stage a portable SwitchHosts Lite directory and compile an all-users NSIS setup.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
source "$ROOT/scripts/release-common.sh"
cd "$ROOT"

usage() {
  cat <<'EOF'
Usage: scripts/bundle-windows.sh [--bin PATH] [--out DIR] [--setup-out DIR]
                                  [--release|--debug] [--target TRIPLE]
                                  [--require-installer] [--version]

Default stage: dist/windows/SwitchHostsLite/switch-hosts-lite.exe
Default setup: dist/SwitchHostsLite-<version>-windows-<arch>-setup.exe
Missing cross targets/linkers skip with exit 0. --require-installer makes missing
NSIS a failure (used by release CI). Set MAKENSIS to the makensis executable.
EOF
}

BIN_NAME="switch-hosts-lite.exe"
BIN=""
OUT_DIR="$ROOT/dist/windows"
SETUP_OUT="$ROOT/dist"
BUILD_RELEASE=1
TARGET=""
TARGET_EXPLICIT=0
REQUIRE_INSTALLER=0
PRINT_VERSION=0
while [[ $# -gt 0 ]]; do
  case "$1" in
    --bin) BIN="${2:?--bin requires a path}"; shift 2 ;;
    --out) OUT_DIR="${2:?--out requires a directory}"; shift 2 ;;
    --setup-out) SETUP_OUT="${2:?--setup-out requires a directory}"; shift 2 ;;
    --release) BUILD_RELEASE=1; shift ;;
    --debug) BUILD_RELEASE=0; shift ;;
    --target) TARGET="${2:?--target requires a value}"; TARGET_EXPLICIT=1; shift 2 ;;
    --require-installer) REQUIRE_INSTALLER=1; shift ;;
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
case "$TARGET" in
  "") ;;
  x86_64-pc-windows-msvc|aarch64-pc-windows-msvc) ;;
  *) echo "unsupported Windows target: $TARGET" >&2; exit 1 ;;
esac

version_quad() {
  [[ "$1" =~ ^([0-9]+)\.([0-9]+)\.([0-9]+)([-+].*)?$ ]] || return 1
  printf '%s.%s.%s.0\n' "${BASH_REMATCH[1]}" "${BASH_REMATCH[2]}" "${BASH_REMATCH[3]}"
}
is_windows_host() { case "$(uname -s 2>/dev/null || true)" in MINGW*|MSYS*|CYGWIN*) return 0;; esac; return 1; }
host_triple() { rustc -vV 2>/dev/null | python3 -c 'import sys; print(next((l[6:].strip() for l in sys.stdin if l.startswith("host:")), ""))'; }
is_host_target() { [[ -n "$TARGET" && "$TARGET" == "$(host_triple)" ]]; }
linker_env_name() { printf 'CARGO_TARGET_%s_LINKER' "$(printf '%s' "$TARGET" | tr 'abcdefghijklmnopqrstuvwxyz-' 'ABCDEFGHIJKLMNOPQRSTUVWXYZ_')"; }
rust_target_installed() { command -v rustup >/dev/null 2>&1 && rustup target list --installed 2>/dev/null | python3 -c 'import sys; sys.exit(0 if sys.argv[1] in sys.stdin.read().splitlines() else 1)' "$TARGET"; }
windows_linker_available() {
  local env_name
  env_name="$(linker_env_name)"
  [[ -n "${!env_name:-}" ]] && return 0
  command -v cargo-xwin >/dev/null 2>&1 && return 0
  command -v xwin >/dev/null 2>&1 && return 0
  if command -v lld-link >/dev/null 2>&1 && [[ -d "${XWIN_DIR:-$HOME/.xwin}" ]]; then return 0; fi
  command -v link.exe >/dev/null 2>&1 && return 0
  python3 - "$ROOT" "${CARGO_HOME:-$HOME/.cargo}" "$TARGET" <<'PY'
import pathlib, re, sys
for base in map(pathlib.Path, sys.argv[1:3]):
    for name in ("config.toml", "config"):
        path = base / ".cargo" / name if base.name != ".cargo" else base / name
        if path.is_file() and sys.argv[3] in path.read_text() and re.search(r"(?m)^\s*linker\s*=", path.read_text()):
            raise SystemExit(0)
raise SystemExit(1)
PY
}
can_build_target() {
  is_host_target && return 0
  rust_target_installed || return 1
  is_windows_host || windows_linker_available
}
skip_windows() {
  echo "skip: Windows bundle ($TARGET): target or linker unavailable; not installing a cross compiler" >&2
  exit 0
}
profile_dir() { if [[ "$BUILD_RELEASE" -eq 1 ]]; then echo release; else echo debug; fi; }
default_bin_path() {
  local target_dir
  target_dir="$(cargo_target_dir)"
  if is_host_target; then echo "$target_dir/$(profile_dir)/$BIN_NAME"
  else echo "$target_dir/$TARGET/$(profile_dir)/$BIN_NAME"
  fi
}
pe_info() {
  python3 - "$1" <<'PY'
import struct, sys
with open(sys.argv[1], "rb") as executable:
    header = executable.read(64)
    if len(header) < 64 or header[:2] != b"MZ":
        raise SystemExit(1)
    executable.seek(struct.unpack_from("<I", header, 0x3C)[0])
    signature = executable.read(6)
    if len(signature) != 6 or signature[:4] != b"PE\0\0":
        raise SystemExit(1)
    machine = struct.unpack_from("<H", signature, 4)[0]
    print({0x8664: "x86_64-pc-windows-msvc", 0xAA64: "aarch64-pc-windows-msvc"}.get(machine, ""))
PY
}
find_makensis() {
  if [[ -n "${MAKENSIS:-}" && -x "$MAKENSIS" ]]; then printf '%s\n' "$MAKENSIS"; return; fi
  if command -v makensis >/dev/null 2>&1; then command -v makensis; return; fi
  local candidate
  for candidate in "/c/Program Files (x86)/NSIS/makensis.exe" "/c/Program Files/NSIS/makensis.exe"; do
    if [[ -x "$candidate" ]]; then printf '%s\n' "$candidate"; return; fi
  done
  return 1
}
native_path() { if command -v cygpath >/dev/null 2>&1; then cygpath -aw "$1"; else printf '%s' "$1"; fi; }
makensis_flag() { if is_windows_host; then printf '/%s' "$1"; else printf -- '-%s' "$1"; fi; }

if [[ -z "$TARGET" ]]; then
  if is_windows_host; then TARGET="$(host_triple)"; fi
  TARGET="${TARGET:-x86_64-pc-windows-msvc}"
fi
if [[ -z "$BIN" ]]; then
  candidate="$(default_bin_path)"
  if [[ -f "$candidate" ]]; then
    BIN="$candidate"
  elif can_build_target; then
    extra=()
    if ! is_host_target; then extra+=(--target "$TARGET"); fi
    if [[ "$BUILD_RELEASE" -eq 1 ]]; then extra+=(--release); fi
    if command -v cargo-xwin >/dev/null 2>&1 && ! is_windows_host; then
      cargo xwin build --locked "${extra[@]}"
    else
      cargo build --locked "${extra[@]}"
    fi
    BIN="$(default_bin_path)"
  else
    skip_windows
  fi
fi
[[ -f "$BIN" ]] || { echo "not a Windows executable: $BIN" >&2; exit 1; }
PE_TARGET="$(pe_info "$BIN")" || { echo "not a Windows PE executable: $BIN" >&2; exit 1; }
if [[ "$TARGET_EXPLICIT" -eq 1 && "$PE_TARGET" != "$TARGET" ]]; then
  echo "binary architecture $PE_TARGET does not match requested target $TARGET" >&2
  exit 1
fi
TARGET="$PE_TARGET"
BIN="$(cd "$(dirname "$BIN")" && pwd)/$(basename "$BIN")"
KEY="windows-${TARGET%%-*}"
ICON="$ROOT/assets/icon.ico"
LICENSE="$ROOT/LICENSE"
[[ -s "$ICON" && -s "$LICENSE" ]] || { echo "missing icon.ico or LICENSE" >&2; exit 1; }
mkdir -p "$OUT_DIR"
OUT_DIR="$(cd "$OUT_DIR" && pwd)"
STAGE="$OUT_DIR/SwitchHostsLite"
STAGE_WORK="$(mktemp -d "$OUT_DIR/.SwitchHostsLite-stage.XXXXXX")"
TEMP_STAGE="$STAGE_WORK/SwitchHostsLite"
PREVIOUS=""
SETUP_WORK=""
cleanup() {
  local status=$?
  if [[ -n "$PREVIOUS" && ! -e "$STAGE" && ! -L "$STAGE" ]]; then
    if ! mv "$PREVIOUS" "$STAGE"; then echo "could not restore $STAGE" >&2; fi
  fi
  if [[ -z "$PREVIOUS" || ! -e "$PREVIOUS" ]]; then rm -rf "$STAGE_WORK" || true
  else echo "previous stage preserved in $STAGE_WORK" >&2
  fi
  if [[ -n "$SETUP_WORK" ]]; then rm -rf "$SETUP_WORK" || true; fi
  exit "$status"
}
trap cleanup EXIT
mkdir -p "$TEMP_STAGE"
cp "$BIN" "$TEMP_STAGE/$BIN_NAME"
cp "$ICON" "$TEMP_STAGE/icon.ico"
cp "$LICENSE" "$TEMP_STAGE/LICENSE.txt"
if [[ -e "$STAGE" || -L "$STAGE" ]]; then
  PREVIOUS="$STAGE_WORK/SwitchHostsLite.previous"
  mv "$STAGE" "$PREVIOUS"
fi
mv "$TEMP_STAGE" "$STAGE" || { echo "could not publish $STAGE" >&2; exit 1; }
PREVIOUS=""
echo "bundled $STAGE/$BIN_NAME"
if ! MAKENSIS_BIN="$(find_makensis)"; then
  if [[ "$REQUIRE_INSTALLER" -eq 1 ]]; then echo "error: makensis not found; install NSIS or set MAKENSIS" >&2; exit 1; fi
  echo "skip: Windows setup (makensis not found; portable directory was staged)"
  exit 0
fi
mkdir -p "$SETUP_OUT"
SETUP_OUT="$(cd "$SETUP_OUT" && pwd)"
SETUP="$SETUP_OUT/SwitchHostsLite-$VERSION-$KEY-setup.exe"
SETUP_WORK="$(mktemp -d "$SETUP_OUT/.SwitchHostsLite-nsis.XXXXXX")"
TEMP_SETUP="$SETUP_WORK/$(basename "$SETUP")"
if is_windows_host; then export MSYS_NO_PATHCONV=1; fi
"$MAKENSIS_BIN" "$(makensis_flag V2)" \
  "$(makensis_flag INPUTCHARSET)" "UTF8" \
  "$(makensis_flag "DVERSION=$VERSION")" \
  "$(makensis_flag "DVERSIONQUAD=$(version_quad "$VERSION")")" \
  "$(makensis_flag "DAPP_SRC=$(native_path "$STAGE/$BIN_NAME")")" \
  "$(makensis_flag "DAPP_ICON=$(native_path "$ICON")")" \
  "$(makensis_flag "DOUT_FILE=$(native_path "$TEMP_SETUP")")" \
  "$(native_path "$ROOT/scripts/windows/installer.nsi")"
[[ -s "$TEMP_SETUP" ]] || { echo "NSIS did not produce a non-empty installer" >&2; exit 1; }
mv -f "$TEMP_SETUP" "$SETUP"
echo "setup    $SETUP"
