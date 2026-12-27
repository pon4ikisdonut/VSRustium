#!/usr/bin/env bash
# Run in the disposable Debian 12 builder with a read-only source checkout.
set -euo pipefail
if [[ ! -f /.dockerenv ]]; then
    echo 'Run this script in a disposable Debian build container.' >&2
    exit 1
fi
out=${1:?release directory required}
bash scripts/linux-dependencies.sh
[[ "$(python3 scripts/release.py version)" == "${VERSION:?expected version required}" ]]

cargo build --release --locked -p vsr-app
binary="${CARGO_TARGET_DIR:-target}/release/vsr-app"
verify=$(mktemp -d)
export VSRUSTIUM_USER_DATA_DIR="$verify/profile"
[[ "$("$binary" --version)" == "VSRustium $VERSION" ]]
"$binary" --smoke-test

# Exercise the actual binary on a private X11 display before packaging it.
DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
    xvfb xauth xdotool libgl1-mesa-dri libglx-mesa0 libxkbcommon-x11-0 fonts-dejavu-core
bash scripts/check-linux-desktop.sh "$binary"

python3 scripts/package-deb.py "$binary"
deb="vsrustium_${VERSION}_amd64.deb"
install -m 755 "$binary" "$out/vsr-app"
install -m 644 "${CARGO_TARGET_DIR:-target}/deb/$deb" "$out/$deb"
dpkg-deb --info "$out/$deb"
[[ "$(dpkg-deb -f "$out/$deb" Package)" == vsrustium ]]
[[ "$(dpkg-deb -f "$out/$deb" Version)" == "$VERSION" ]]
[[ "$(dpkg-deb -f "$out/$deb" Architecture)" == amd64 ]]
glibc=$(dpkg-deb -f "$out/$deb" Depends | sed -nE 's/^libc6 \(>= ([0-9.]+)\).*/\1/p')
if [[ -z "$glibc" ]] || ! dpkg --compare-versions "$glibc" le 2.36; then
    echo "Expected a glibc requirement at or below 2.36, got '$glibc'" >&2
    exit 1
fi
dpkg-deb --extract "$out/$deb" "$verify/root"
cmp "$out/vsr-app" "$verify/root/usr/bin/vsr-app"
[[ "$("$verify/root/usr/bin/vsr-app" --version)" == "VSRustium $VERSION" ]]
"$verify/root/usr/bin/vsr-app" --smoke-test
python3 scripts/release.py arch "$out"

# Pin the runtime bytes before creating or running any AppImage. The offline
# check rebuilds the complete SquashFS payload from this same release binary.
curl --fail --silent --show-error --proto '=https' --proto-redir '=https' \
    --location --max-redirs 5 --retry 3 --max-time 90 --max-filesize 944632 \
    --output "$verify/runtime" \
    https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64
python3 -B scripts/appimage.py "$out" --runtime "$verify/runtime"
image="$out/vsrustium-$VERSION-x86_64.AppImage"
[[ "$("$image" --appimage-extract-and-run --version)" == "VSRustium $VERSION" ]]
"$image" --appimage-extract-and-run --smoke-test
