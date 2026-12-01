#!/usr/bin/env bash
set -euo pipefail

sudo apt-get update
sudo apt-get install -y --no-install-recommends \
  build-essential pkg-config libfontconfig1-dev libwayland-dev libxcb1-dev \
  libxkbcommon-dev libxkbcommon-x11-dev
