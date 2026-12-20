#!/usr/bin/env bash
# Build dist/BrioCam-<version>-<arch>.AppImage.
#
# Normally run through build-in-docker.sh. Running it directly also works
# (needs mksquashfs and rsvg-convert), but the AppImage then needs at least
# the glibc of the machine it was built on.
#
# An AppImage is a small "runtime" executable with a squashfs image of the
# app appended. RUNTIME picks which runtime:
#
#   classic (default)  AppImageKit's runtime. Uses the system's libfuse2.
#                      Works with AppImageLauncher 2.x, which is still the
#                      current stable release and breaks the static runtime.
#   static             The newer static type2 runtime: needs no libfuse2,
#                      but does not start on hosts with AppImageLauncher 2.x.
set -euo pipefail

cd "$(dirname "$0")/../.."
APP_ID=io.github.lukasvosyka.BrioCam
ARCH=$(uname -m)
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n1)
RUNTIME=${RUNTIME:-classic}
OUT=${CARGO_TARGET_DIR:-target/appimage}
export CARGO_TARGET_DIR=$OUT

case $RUNTIME/$ARCH in
  classic/x86_64)
    RUNTIME_URL=https://github.com/AppImage/AppImageKit/releases/download/continuous/runtime-x86_64
    RUNTIME_SHA=66f5b22f035022b8bdebb54c066aa6edc7b5db282fe6cdb372e7965f80772557 ;;
  classic/aarch64)
    RUNTIME_URL=https://github.com/AppImage/AppImageKit/releases/download/continuous/runtime-aarch64
    RUNTIME_SHA=a9c09a26acb16590370e1ad0310c6f49b2677b0cecc9037fa74bdd53ec5e891f ;;
  static/x86_64)
    RUNTIME_URL=https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64
    RUNTIME_SHA=2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d ;;
  static/aarch64)
    RUNTIME_URL=https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-aarch64
    RUNTIME_SHA=00cbdfcf917cc6c0ff6d3347d59e0ca1f7f45a6df1a428a0d6d8a78664d87444 ;;
  *) echo "unsupported RUNTIME/architecture: $RUNTIME/$ARCH" >&2; exit 1 ;;
esac
# The classic runtime reads only xz and zlib images.
COMP=$([ "$RUNTIME" = classic ] && echo xz || echo zstd)

mkdir -p "$OUT/tools" dist
RUNTIME_FILE=$OUT/tools/runtime-$RUNTIME-$ARCH
if [ ! -f "$RUNTIME_FILE" ] || ! echo "$RUNTIME_SHA  $RUNTIME_FILE" | sha256sum -c --quiet - 2>/dev/null; then
  curl -sSLf -o "$RUNTIME_FILE.part" "$RUNTIME_URL"
  echo "$RUNTIME_SHA  $RUNTIME_FILE.part" | sha256sum -c --quiet - || { echo "checksum mismatch: $RUNTIME_URL" >&2; exit 1; }
  mv "$RUNTIME_FILE.part" "$RUNTIME_FILE"
fi

echo "==> building briocam $VERSION ($ARCH)"
cargo build --release --locked

echo "==> assembling AppDir"
APPDIR=$OUT/AppDir
rm -rf "$APPDIR"
install -Dm755 "$OUT/release/briocam" "$APPDIR/usr/bin/briocam"
install -Dm644 "packaging/$APP_ID.desktop" "$APPDIR/usr/share/applications/$APP_ID.desktop"
install -Dm644 "packaging/$APP_ID.svg" "$APPDIR/usr/share/icons/hicolor/scalable/apps/$APP_ID.svg"
install -Dm644 "packaging/$APP_ID.metainfo.xml" "$APPDIR/usr/share/metainfo/$APP_ID.appdata.xml"
install -Dm644 LICENSE "$APPDIR/usr/share/licenses/briocam/LICENSE"
mkdir -p "$APPDIR/usr/share/icons/hicolor/256x256/apps"
rsvg-convert -w 256 -h 256 "packaging/$APP_ID.svg" -o "$APPDIR/usr/share/icons/hicolor/256x256/apps/$APP_ID.png"
cp "$APPDIR/usr/share/applications/$APP_ID.desktop" "$APPDIR/"
cp "$APPDIR/usr/share/icons/hicolor/256x256/apps/$APP_ID.png" "$APPDIR/$APP_ID.png"
ln -s "$APP_ID.png" "$APPDIR/.DirIcon"
ln -s usr/bin/briocam "$APPDIR/AppRun"

echo "==> packing ($RUNTIME runtime, $COMP)"
SUFFIX=$([ "$RUNTIME" = classic ] && echo "" || echo "-static")
TARGET=dist/BrioCam-$VERSION-$ARCH$SUFFIX.AppImage
rm -f "$OUT/app.squashfs" "$TARGET"
mksquashfs "$APPDIR" "$OUT/app.squashfs" -root-owned -noappend -no-xattrs -quiet -no-progress -comp "$COMP" \
  -mkfs-time "${SOURCE_DATE_EPOCH:-0}" -all-time "${SOURCE_DATE_EPOCH:-0}"
cat "$RUNTIME_FILE" "$OUT/app.squashfs" > "$TARGET"
chmod 755 "$TARGET"
(cd dist && sha256sum "$(basename "$TARGET")" > "$(basename "$TARGET").sha256")
echo "==> $TARGET ($(du -h "$TARGET" | cut -f1))"
