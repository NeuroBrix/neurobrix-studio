#!/usr/bin/env bash
# Install the Studio .deb on a clean distribution image and prove it starts.
# Usage: linux-package-smoke.sh <path-to.deb>
# Runs as root inside a plain ubuntu:22.04 or debian:12 container.
set -euo pipefail

deb="$(readlink -f "${1:?usage: linux-package-smoke.sh <package.deb>}")"
. /etc/os-release
echo "Smoke test on ${PRETTY_NAME}: $(basename "$deb")"

export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
# apt resolves the package's declared dependencies, libc6 floor included:
# an unsatisfiable floor fails here, before anything runs.
apt-get install --yes --no-install-recommends "$deb" xvfb xauth dbus-x11

binary="$(dpkg -L "$(dpkg-deb -f "$deb" Package)" | grep -E '^/usr/bin/[^/]+$' | head -n 1)"
test -n "$binary" || { echo "::error::The package installs no program under /usr/bin."; exit 1; }
echo "Installed program: $binary"

missing="$(ldd "$binary" | grep 'not found' || true)"
if [ -n "$missing" ]; then
  echo "::error::Unresolved libraries on ${PRETTY_NAME}:"
  echo "$missing"
  exit 1
fi

# The program must start and keep running: a C library or loader mismatch
# ends it at once. `timeout` returning 124 means it was still alive.
set +e
xvfb-run --auto-servernum timeout 20 dbus-launch --exit-with-session "$binary" >/tmp/studio.log 2>&1
rc=$?
set -e
if [ "$rc" -ne 124 ]; then
  echo "::error::Studio exited with code ${rc} on ${PRETTY_NAME} instead of running."
  tail -n 40 /tmp/studio.log
  exit 1
fi
echo "Studio started and kept running on ${PRETTY_NAME}."
