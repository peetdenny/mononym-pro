#!/usr/bin/env bash
# Builds Mononym as a universal (Apple Silicon + Intel) Mac app and packs it
# into a .dmg in dist/. Runs on macOS only: it needs lipo, sips, iconutil,
# codesign and hdiutil, which come with Xcode's command line tools.
#
#   scripts/package-macos.sh            # build dist/Mononym-<version>-macos-universal.dmg
#   RELEASE_TAG=v0.3.0 scripts/...      # also fail unless the tag matches the version
#
# The app is ad-hoc signed, not signed with an Apple Developer ID, so macOS
# asks the user to confirm the first launch. See README.md, "Installing on a Mac".
set -euo pipefail

cd "$(dirname "$0")/.."

APP_NAME="Mononym"
BUNDLE_ID="io.github.peetdenny.mononym"
BIN="mononym-app"
ICON_PNG="crates/app/assets/icon/mononym.png"
TARGETS=(aarch64-apple-darwin x86_64-apple-darwin)
export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-11.0}"

# The version comes from the workspace Cargo.toml, the same place the app
# reads it from for the version shown in its corner.
VERSION="$(cargo metadata --no-deps --format-version 1 |
    python3 -c 'import json,sys; print(next(p["version"] for p in json.load(sys.stdin)["packages"] if p["name"]=="mononym-app"))')"

if [[ -n "${RELEASE_TAG:-}" && "$RELEASE_TAG" != "v$VERSION" ]]; then
    echo "error: tag $RELEASE_TAG doesn't match the version in Cargo.toml ($VERSION)." >&2
    echo "Bump [workspace.package] version to match the tag, or tag v$VERSION instead." >&2
    exit 1
fi
echo "Packaging $APP_NAME $VERSION"

# 1. Build for both architectures and join them into one universal binary.
for target in "${TARGETS[@]}"; do
    rustup target add "$target" >/dev/null
    cargo build --release --locked -p "$BIN" --target "$target"
done
DIST="dist"
rm -rf "$DIST"
mkdir -p "$DIST"
UNIVERSAL="$DIST/$BIN"
SLICES=()
for target in "${TARGETS[@]}"; do
    SLICES+=("target/$target/release/$BIN")
done
lipo -create -output "$UNIVERSAL" "${SLICES[@]}"
lipo -info "$UNIVERSAL"

# 2. Lay out Mononym.app.
APP="$DIST/$APP_NAME.app"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$UNIVERSAL" "$APP/Contents/MacOS/$APP_NAME"
chmod +x "$APP/Contents/MacOS/$APP_NAME"

# Icon: resize the 1024 px master into an .iconset, then compile it to .icns.
ICONSET="$DIST/$APP_NAME.iconset"
mkdir -p "$ICONSET"
for size in 16 32 128 256 512; do
    sips -z "$size" "$size" "$ICON_PNG" --out "$ICONSET/icon_${size}x${size}.png" >/dev/null
    double=$((size * 2))
    sips -z "$double" "$double" "$ICON_PNG" --out "$ICONSET/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$ICONSET" -o "$APP/Contents/Resources/$APP_NAME.icns"
rm -rf "$ICONSET"

cat >"$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key><string>en</string>
    <key>CFBundleDisplayName</key><string>$APP_NAME</string>
    <key>CFBundleExecutable</key><string>$APP_NAME</string>
    <key>CFBundleIconFile</key><string>$APP_NAME</string>
    <key>CFBundleIdentifier</key><string>$BUNDLE_ID</string>
    <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
    <key>CFBundleName</key><string>$APP_NAME</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$VERSION</string>
    <key>CFBundleVersion</key><string>$VERSION</string>
    <key>LSApplicationCategoryType</key><string>public.app-category.music</string>
    <key>LSMinimumSystemVersion</key><string>$MACOSX_DEPLOYMENT_TARGET</string>
    <key>NSHighResolutionCapable</key><true/>
    <key>NSMicrophoneUsageDescription</key><string>Mononym uses the microphone to record your own samples, when you ask it to.</string>
    <key>NSHumanReadableCopyright</key><string>Free software under the GNU GPL, version 3 or later.</string>
</dict>
</plist>
PLIST
plutil -lint "$APP/Contents/Info.plist"

# 3. Ad-hoc sign the whole bundle. This isn't a Developer ID signature, but
#    Apple Silicon refuses to run unsigned code at all, and a bundle signature
#    lets macOS offer "Open Anyway" rather than calling the app damaged.
codesign --force --deep --sign - "$APP"
codesign --verify --deep --strict "$APP"

# 4. Pack a .dmg with an Applications shortcut to drag the app onto.
STAGE="$DIST/dmg"
mkdir -p "$STAGE"
cp -R "$APP" "$STAGE/"
ln -s /Applications "$STAGE/Applications"
DMG="$DIST/$APP_NAME-$VERSION-macos-universal.dmg"
hdiutil create -volname "$APP_NAME $VERSION" -srcfolder "$STAGE" -ov -format UDZO "$DMG"
rm -rf "$STAGE" "$UNIVERSAL"

echo "Built $DMG"
if [[ -n "${GITHUB_OUTPUT:-}" ]]; then
    echo "dmg=$DMG" >>"$GITHUB_OUTPUT"
    echo "version=$VERSION" >>"$GITHUB_OUTPUT"
fi
