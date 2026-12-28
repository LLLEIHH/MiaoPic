#!/usr/bin/env bash
set -euo pipefail

# Idempotent, non-interactive environment setup for MiaoPic cloud/Linux VMs.
# Installs native build/runtime dependencies, Qt 6.8.3 (with qtshadertools),
# configures shell environment exports, and pre-fetches Rust workspace crates.

if [ "$(uname -s)" = "Linux" ]; then
  APT_PACKAGES=(
    nasm
    libgl1-mesa-dev
    libegl1-mesa-dev
    libgles2-mesa-dev
    libgl1-mesa-dri
    libvulkan-dev
    libxkbcommon-dev
    libxkbcommon-x11-0
    libfontconfig1-dev
    libfreetype-dev
    libdbus-1-3
    libglib2.0-0
    libgbm1
    libdrm2
    libxcb-cursor0
    libxcb-icccm4
    libxcb-image0
    libxcb-keysyms1
    libxcb-randr0
    libxcb-render-util0
    libxcb-shape0
    libxcb-xinerama0
    libxcb-xkb1
    libx11-xcb1
    libxrender1
    libxi6
    xvfb
  )

  MISSING_PACKAGES=()
  for pkg in "${APT_PACKAGES[@]}"; do
    status="$(dpkg-query -W -f='${Status}' "${pkg}" 2>/dev/null || true)"
    if [ "${status}" != "install ok installed" ]; then
      status="$(dpkg-query -W -f='${Status}' "${pkg}t64" 2>/dev/null || true)"
    fi
    if [ "${status}" != "install ok installed" ]; then
      MISSING_PACKAGES+=("${pkg}")
    fi
  done

  if [ "${#MISSING_PACKAGES[@]}" -gt 0 ]; then
    SUDO=""
    if [ "$(id -u)" -ne 0 ] && command -v sudo >/dev/null 2>&1; then
      SUDO="sudo"
    fi
    ${SUDO} env DEBIAN_FRONTEND=noninteractive apt-get update
    ${SUDO} env DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends "${MISSING_PACKAGES[@]}"
  fi

  QT_DIR="${HOME}/Qt"
  QT_ROOT_DIR="${QT_DIR}/6.8.3/gcc_64"
  if [ ! -f "${QT_ROOT_DIR}/lib/cmake/Qt6ShaderTools/Qt6ShaderToolsConfig.cmake" ]; then
    if ! python3 -c 'import aqt' >/dev/null 2>&1; then
      python3 -m pip install --user --quiet aqtinstall 2>/dev/null \
        || python3 -m pip install --user --quiet --break-system-packages aqtinstall
    fi
    mkdir -p "${QT_DIR}"
    python3 -m aqt install-qt linux desktop 6.8.3 linux_gcc_64 -O "${QT_DIR}" -m qtshadertools
  fi

  touch "${HOME}/.bashrc"
  sed -i '/case \$- in/,/esac/d' "${HOME}/.bashrc" 2>/dev/null || true

  BASHRC_LINES=(
    'export QT_ROOT="${HOME}/Qt/6.8.3/gcc_64"'
    'export CMAKE_PREFIX_PATH="${HOME}/Qt/6.8.3/gcc_64${CMAKE_PREFIX_PATH:+:$CMAKE_PREFIX_PATH}"'
    'export PATH="${HOME}/Qt/6.8.3/gcc_64/bin:${HOME}/.local/bin:${PATH}"'
    'export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS="-C link-arg=-Wl,-Bsymbolic"'
  )
  for line in "${BASHRC_LINES[@]}"; do
    grep -qxF "${line}" "${HOME}/.bashrc" || echo "${line}" >> "${HOME}/.bashrc"
  done
fi

cargo fetch --locked
