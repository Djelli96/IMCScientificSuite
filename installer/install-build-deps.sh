#!/usr/bin/env bash
# Build dependencies shared by the CI and release workflows.
set -euo pipefail
sudo apt-get update
sudo apt-get install -y --no-install-recommends \
    build-essential cmake pkg-config binutils zlib1g-dev \
    libfontconfig1-dev libfreetype-dev libx11-dev libx11-xcb-dev \
    libxcursor-dev libxi-dev libxkbcommon-dev libxkbcommon-x11-dev \
    libwayland-dev libgl1-mesa-dev libegl1-mesa-dev libdbus-1-dev
