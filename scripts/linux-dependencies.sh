#!/usr/bin/env bash
# Common build dependencies for hosted Ubuntu checks and Debian release builds.
set -euo pipefail
export DEBIAN_FRONTEND=noninteractive
apt-get update
apt-get install -y --no-install-recommends \
    pkg-config libx11-dev libxcb1-dev libxcb-render0-dev libxcb-shape0-dev \
    libxcb-xfixes0-dev libxcursor-dev libxi-dev libxrandr-dev libxkbcommon-dev \
    libxkbcommon-x11-dev libwayland-dev libgtk-3-dev libfontconfig1-dev libgl1-mesa-dev \
    binutils python3 zstd openssl desktop-file-utils squashfs-tools ca-certificates curl
