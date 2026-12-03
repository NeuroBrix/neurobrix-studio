#!/usr/bin/env bash
# Prove a built .deb runs on the oldest supported glibc and declares that floor.
# Usage: check-glibc-floor.sh <path-to.deb> <floor, e.g. 2.35>
set -euo pipefail

deb="${1:?usage: check-glibc-floor.sh <package.deb> <glibc floor>}"
floor="${2:?usage: check-glibc-floor.sh <package.deb> <glibc floor>}"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
dpkg-deb -x "$deb" "$work"

needed="$(find "$work/usr/bin" -type f -exec objdump -T {} + \
  | grep -oE 'GLIBC_[0-9]+\.[0-9]+' | sed 's/GLIBC_//' | sort -uV | tail -n 1)"
echo "Highest glibc symbol version needed: ${needed}"
if [ "$(printf '%s\n%s\n' "$needed" "$floor" | sort -V | tail -n 1)" != "$floor" ]; then
  echo "::error::The binary needs GLIBC_${needed}, above the supported floor ${floor}."
  exit 1
fi

depends="$(dpkg-deb -f "$deb" Depends)"
echo "Depends: ${depends}"
if ! printf '%s' "$depends" | grep -qE "libc6 \(>= ${floor//./\\.}\)"; then
  echo "::error::The package does not declare libc6 (>= ${floor})."
  exit 1
fi
echo "glibc floor ${floor} holds and is declared."
