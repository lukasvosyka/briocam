#!/usr/bin/env bash
# Build the AppImage inside a Debian 12 container (see Dockerfile), as your
# own user so the files it writes stay yours.
set -euo pipefail
cd "$(dirname "$0")/../.."
docker build -q -t briocam-appimage packaging/appimage >/dev/null
docker run --rm \
  --user "$(id -u):$(id -g)" \
  -e HOME=/tmp \
  -e CARGO_HOME=/src/target/appimage/cargo-home \
  -e RUNTIME="${RUNTIME:-classic}" \
  -v "$PWD:/src" -w /src \
  briocam-appimage packaging/appimage/build.sh
