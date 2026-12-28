#!/usr/bin/env bash
# Only run in an ephemeral archlinux:base-devel container. Never install on the runner.
set -euo pipefail
if [[ ! -f /.dockerenv || -z "${VSRUSTIUM_DISPOSABLE_BUILDER:-}" ]]; then
    echo 'Only run this installation test inside a disposable Arch build container.' >&2
    exit 1
fi
out=${1:?release directory required}
deb="vsrustium_${VERSION:?expected version required}_amd64.deb"
pkg="vsrustium-$VERSION-1-x86_64.pkg.tar.zst"
useradd --create-home --user-group builder
install -d -o builder -g builder /build
cd /build
install -m 644 "$out/PKGBUILD" "$out/$deb" .
# Read the actual declared runtime dependencies. makepkg still checks them,
# verifies the Debian hash, and runs unprivileged with only local sources.
info=$(runuser -u builder -- makepkg --printsrcinfo)
mapfile -t deps < <(awk '$1 == "depends" && $2 == "=" {print $3}' <<< "$info")
(( ${#deps[@]} > 0 ))
pacman -Syu --noconfirm --needed "${deps[@]}"
runuser -u builder -- env SOURCE_DATE_EPOCH="${SOURCE_DATE_EPOCH:?}" makepkg --noconfirm
[[ "$(pacman -Qp "$pkg")" == "vsrustium $VERSION-1" ]]
pacman -Qip "$pkg"
pacman -U --noconfirm "$pkg"
pacman -Qk vsrustium
cmp "$out/vsr-app" /usr/bin/vsr-app
[[ "$(runuser -u builder -- /usr/bin/vsr-app --version)" == "VSRustium $VERSION" ]]
runuser -u builder -- /usr/bin/vsr-app --smoke-test
install -m 644 "$pkg" "$out/$pkg"
cd "$out"
sha256sum vsr-app "$deb" "$pkg" "vsrustium-$VERSION-x86_64.AppImage" PKGBUILD > SHA256SUMS
sha256sum --check --strict SHA256SUMS
