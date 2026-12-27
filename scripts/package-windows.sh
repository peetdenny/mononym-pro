#!/usr/bin/env bash
# Builds Mononym for 64-bit Windows and packs it into a .zip in dist/. Runs on
# Windows in Git Bash, with Rust's MSVC toolchain and 7-Zip on the PATH.
#
#   scripts/package-windows.sh   # build dist/Mononym-<version>-windows-x64.zip
#
# The app isn't signed, so Windows warns before the first launch. The notes
# packed beside it say how to open it.
set -euo pipefail

cd "$(dirname "$0")/.."

TARGET=x86_64-pc-windows-msvc
VERSION="$(cargo pkgid -p mononym-app | sed 's/.*[#@]//')"
NAME="Mononym-$VERSION-windows-x64"
echo "Packaging $NAME"

cargo build --release --locked -p mononym-app --target "$TARGET"

rm -rf "dist/$NAME" "dist/$NAME.zip"
mkdir -p "dist/$NAME"
cp "target/$TARGET/release/mononym-app.exe" "dist/$NAME/Mononym.exe"
cp LICENSE "dist/$NAME/Licence.txt"
cp scripts/windows-read-me.txt "dist/$NAME/Read me first.txt"
(cd dist && 7z a "$NAME.zip" "$NAME" >/dev/null)

echo "Built dist/$NAME.zip"
if [[ -n "${GITHUB_OUTPUT:-}" ]]; then
    echo "name=$NAME" >>"$GITHUB_OUTPUT"
fi
