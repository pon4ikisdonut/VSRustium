#!/bin/bash
# Package one Darwin target on a macOS runner and verify the extracted app.
set -euo pipefail
target=${1:?Rust target required}
case "$target" in
  aarch64-apple-darwin) arch=arm64 ;;
  x86_64-apple-darwin) arch=x86_64 ;;
  *) echo "Unsupported target: $target" >&2; exit 1 ;;
esac
version=${VERSION:?Release version required}
out="$PWD/target/macos/$arch"
mkdir -p "$out"
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
app="$stage/VSRustium.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
install -m 755 "target/$target/release/vsr-app" "$app/Contents/MacOS/vsr-app"
cp LICENSE crates/vsr-app/assets/NOTICE.md crates/vsr-app/assets/LICENSE-* "$app/Contents/Resources/"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>VSRustium</string>
  <key>CFBundleIdentifier</key><string>io.github.pon4ikisdonut.vsrustium</string>
  <key>CFBundleExecutable</key><string>vsr-app</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$version</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST
plutil -lint "$app/Contents/Info.plist"
codesign --force --sign - "$app"
archive="vsrustium-$version-macos-$arch.zip"
cd "$out"
ditto -c -k --keepParent "$app" "$archive"
ditto -x -k "$archive" "$stage/check"
extracted="$stage/check/VSRustium.app"
codesign --verify --strict "$extracted"
exe="$extracted/Contents/MacOS/vsr-app"
test "$(lipo -archs "$exe")" = "$arch"
if [[ "$arch" == "$(uname -m)" ]] || arch "-$arch" /usr/bin/true; then
  export VSRUSTIUM_USER_DATA_DIR="$stage/profile"
  test "$("$exe" --version)" = "VSRustium $version"
  "$exe" --smoke-test
else
  echo "::warning::Verified the $arch bundle statically. This host cannot execute it."
fi
shasum -a 256 "$archive" > "$archive.sha256"
shasum -a 256 -c "$archive.sha256"
