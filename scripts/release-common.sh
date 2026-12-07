#!/usr/bin/env bash
# Shared by the packaging scripts; not an executable entry point.

package_version() {
  cargo metadata --format-version 1 --no-deps --locked | python3 -c '
import json, re, sys
metadata = json.load(sys.stdin)
packages = [package for package in metadata["packages"] if package["name"] == "switch-hosts-lite"]
if len(packages) != 1:
    raise SystemExit("cargo metadata did not return exactly one switch-hosts-lite package")
version = packages[0]["version"]
if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?", version):
    raise SystemExit(f"invalid switch-hosts-lite package version: {version!r}")
print(version)
'
}

cargo_target_dir() {
  cargo metadata --format-version 1 --no-deps --locked \
    | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])'
}

bundle_build_version() {
  local version="${1:?bundle_build_version requires a version}"
  [[ "$version" =~ ^([0-9]+)\.([0-9]+)\.([0-9]+)([-+].*)?$ ]] || {
    echo "invalid bundle version: $version" >&2
    return 1
  }
  printf '%s.%s.%s\n' "${BASH_REMATCH[1]}" "${BASH_REMATCH[2]}" "${BASH_REMATCH[3]}"
}

validate_basename() {
  if [[ -z "$1" || "$1" == */* || "$1" == "." || "$1" == ".." ]]; then
    echo "expected a basename, got: $1" >&2
    return 1
  fi
}
