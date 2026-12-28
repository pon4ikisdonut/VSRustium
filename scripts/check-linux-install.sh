#!/usr/bin/env bash
# Validate the exact release files in a fresh, disposable distribution container.
# Mount the six Linux files read-only under /release. Never install on a host.
set -euo pipefail
if [[ ! -f /.dockerenv || ${VSRUSTIUM_DISPOSABLE_BUILDER:-} != 1 ]]; then
    echo 'This check requires a disposable Docker container.' >&2
    exit 1
fi
readonly release_version=${VERSION:?expected a release version}
source /etc/os-release
[[ $release_version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ && $(uname -m) == x86_64 ]]
echo "Testing VSRustium $release_version on $PRETTY_NAME"
cd /release
sha256sum --check --strict SHA256SUMS
case "$ID" in
    debian|ubuntu)
        export DEBIAN_FRONTEND=noninteractive
        apt-get -o Acquire::Retries=2 update
        apt-get -o Acquire::Retries=2 install --no-install-recommends -y "./vsrustium_${release_version}_amd64.deb"
        [[ $(dpkg-query -W -f='${db:Status-Status} ${Version}' vsrustium) == "installed $release_version" ]]
        dpkg-query -S /usr/bin/vsr-app
        ;;
    arch|artix)
        # A mirror can time out and the next one may reject a ranged request.
        # Retry downloads from scratch only inside this disposable container.
        pacman_retry() {
            local attempt
            for attempt in 1 2 3; do
                if pacman --noconfirm "$@"; then
                    return 0
                fi
                if (( attempt == 3 )); then
                    return 1
                fi
                rm -f /var/cache/pacman/pkg/*.part
                sleep 3
            done
        }
        pacman_retry -Syu
        pacman_retry -U "./vsrustium-$release_version-1-x86_64.pkg.tar.zst"
        [[ "$(pacman -Q vsrustium)" == "vsrustium $release_version-1" ]]
        pacman -Qk vsrustium
        pacman -Qo /usr/bin/vsr-app
        ;;
    *)
        echo "Unsupported test image: $ID" >&2
        exit 1
        ;;
esac
read -r expected _ < <(sha256sum vsr-app)
read -r installed _ < <(sha256sum /usr/bin/vsr-app)
[[ "$expected" == "$installed" ]]
test -f /usr/share/applications/vsrustium.desktop
test -f /usr/share/icons/hicolor/scalable/apps/vsrustium.svg
useradd --create-home --user-group vsrverify
[[ "$(runuser -u vsrverify -- /usr/bin/vsr-app --version)" == "VSRustium $release_version" ]]
runuser -u vsrverify -- /usr/bin/vsr-app --smoke-test
# GitHub artifact downloads discard the executable bit. Restore it on a private copy.
install -m 755 "vsrustium-$release_version-x86_64.AppImage" /tmp/vsrustium.AppImage
[[ "$(runuser -u vsrverify -- /tmp/vsrustium.AppImage --appimage-extract-and-run --version)" == "VSRustium $release_version" ]]
runuser -u vsrverify -- /tmp/vsrustium.AppImage --appimage-extract-and-run --smoke-test
echo "Verified VSRustium $release_version on $PRETTY_NAME"
