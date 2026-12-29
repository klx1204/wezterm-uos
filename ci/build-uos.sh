#!/usr/bin/env bash
# Build wezterm inside a Debian 10 (glibc 2.28) container so that the
# resulting binaries run on UOS 20 / Deepin 20 and similar systems.
set -euo pipefail

export DEBIAN_FRONTEND=noninteractive
export HOME="${HOME:-/root}"

# Debian 10 (buster) is archived. Point APT at archive.debian.org so that the
# build environment keeps glibc 2.28, matching UOS 20.
cat >/etc/apt/sources.list <<'EOF'
deb http://archive.debian.org/debian buster main
deb http://archive.debian.org/debian buster-updates main
deb http://archive.debian.org/debian-security buster/updates main
EOF
printf 'Acquire::Check-Valid-Until "false";\nAcquire::Retries "3";\n' >/etc/apt/apt.conf.d/99archive

apt-get update
apt-get install -y --no-install-recommends \
  build-essential \
  ca-certificates \
  cmake \
  curl \
  dpkg-dev \
  fakeroot \
  file \
  git \
  libegl1-mesa-dev \
  libfontconfig1-dev \
  libssl-dev \
  libwayland-dev \
  libx11-xcb-dev \
  libxcb-ewmh-dev \
  libxcb-icccm4-dev \
  libxcb-image0-dev \
  libxcb-keysyms1-dev \
  libxcb-randr0-dev \
  libxcb-render0-dev \
  libxcb-util0-dev \
  libxcb-xkb-dev \
  libxkbcommon-dev \
  libxkbcommon-x11-dev \
  lsb-release \
  pkg-config \
  python3 \
  xdg-utils \
  xorg-dev \
  xz-utils

git config --global --add safe.directory /src

if [ ! -x "$HOME/.cargo/bin/rustup" ]; then
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
    | sh -s -- -y --profile minimal --default-toolchain stable --no-modify-path
fi
export PATH="$HOME/.cargo/bin:$PATH"
rustc --version
cargo --version

cargo build --release --locked \
  -p wezterm \
  -p wezterm-gui \
  -p wezterm-mux-server \
  -p strip-ansi-escapes

bash ci/deploy.sh
