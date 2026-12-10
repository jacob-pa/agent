#!/usr/bin/env bash
set -euo pipefail

ESP32_TARGET=riscv32imc-unknown-none-elf
PI_ZERO_2_W_TARGET=aarch64-unknown-linux-musl
WASM_TARGET=wasm32-unknown-unknown
SYSTEM_PACKAGES=(gcc gcc-c++ make cmake firefox python3-pip)

main() {
    install_system_packages
    install_rustup
    install_rust_components
    install_trunk
    install_coverage_tools
    install_pi_zero_2_w_cross_compiler
    install_espflash
    echo "Dev dependencies installed."
}

install_rustup() {
    if command -v rustup >/dev/null; then
        return
    fi
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y
    source "$HOME/.cargo/env"
}

install_rust_components() {
    rustup toolchain install stable --profile minimal
    rustup component add rustfmt clippy
    rustup target add "$WASM_TARGET" "$ESP32_TARGET" "$PI_ZERO_2_W_TARGET"
}

install_coverage_tools() {
    rustup component add llvm-tools-preview --toolchain stable
    if ! command -v cargo-llvm-cov >/dev/null; then
        cargo install --locked cargo-llvm-cov
    fi
}

install_trunk() {
    if command -v trunk >/dev/null; then
        return
    fi
    cargo install --locked trunk
}

# The TLS library compiles C, so the Pi build needs a C cross compiler: zig provides one.
install_pi_zero_2_w_cross_compiler() {
    if ! command -v cargo-zigbuild >/dev/null; then
        cargo install --locked cargo-zigbuild
    fi
    if ! command -v zig >/dev/null && ! python3 -m ziglang version >/dev/null 2>&1; then
        python3 -m pip install --user ziglang
    fi
}

install_espflash() {
    if command -v espflash >/dev/null; then
        return
    fi
    cargo install --locked espflash
}

install_system_packages() {
    if command -v dnf >/dev/null; then
        sudo dnf install -y "${SYSTEM_PACKAGES[@]}"
    elif command -v apt-get >/dev/null; then
        sudo apt-get update
        sudo apt-get install -y gcc g++ make cmake firefox python3-pip
    elif command -v brew >/dev/null; then
        brew install cmake
        brew install --cask firefox
    else
        echo "Unknown package manager: install ${SYSTEM_PACKAGES[*]} yourself." >&2
        exit 1
    fi
}

main "$@"
