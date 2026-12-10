#!/usr/bin/env bash
set -euo pipefail

ESP32_TARGET=riscv32imc-unknown-none-elf
WASM_TARGET=wasm32-unknown-unknown
PI_ZERO_2_W_TARGET=aarch64-unknown-linux-musl
ESP32_FIRMWARE=crates/runner-esp32
ESP32_CRATES=(-p protocol -p runner -p lan-tools)
MIN_COVERAGE=99
# The e2e crate is test code, and the web page's DOM bindings run only in a browser.
COVERAGE_IGNORED='crates/e2e/|crates/web/src/(main|dom)\.rs'

main() {
    cd "$(dirname "$0")/.."
    check_format
    lint_native
    lint_wasm
    lint_esp32
    run_unit_tests_with_coverage
    run_end_to_end_tests
    build_native
    build_wasm
    build_esp32
    build_pi_zero_2_w
    echo "All checks passed and all binaries built."
}

step() {
    echo
    echo "==> $*"
}

check_format() {
    step "Checking formatting"
    cargo fmt --all -- --check
    (cd "$ESP32_FIRMWARE" && cargo fmt -- --check)
}

lint_native() {
    step "Linting the workspace"
    cargo clippy --workspace --all-targets -- -D warnings
}

lint_wasm() {
    step "Linting the web crate for wasm"
    cargo clippy -p web --target "$WASM_TARGET" -- -D warnings
}

lint_esp32() {
    step "Linting the no_std crates for the ESP32"
    cargo clippy "${ESP32_CRATES[@]}" --target "$ESP32_TARGET" -- -D warnings
    cargo clippy -p runner --no-default-features --target "$ESP32_TARGET" -- -D warnings
    cargo clippy -p lan-tools --no-default-features --target "$ESP32_TARGET" -- -D warnings
    (cd "$ESP32_FIRMWARE" && cargo clippy --release -- -D warnings)
}

# The esp toolchain has no LLVM tools, so coverage is measured with stable.
run_unit_tests_with_coverage() {
    step "Running the unit tests and checking coverage is at least $MIN_COVERAGE%"
    cargo +stable llvm-cov --workspace --exclude e2e \
        --ignore-filename-regex "$COVERAGE_IGNORED" \
        --fail-under-lines "$MIN_COVERAGE" --fail-under-regions "$MIN_COVERAGE" \
        --show-missing-lines
}

run_end_to_end_tests() {
    step "Running the end-to-end tests"
    cargo test -p e2e
}

build_native() {
    step "Building the native binaries"
    cargo build --release
}

build_wasm() {
    step "Building the web page"
    (cd crates/web && trunk build --release)
}

build_esp32() {
    step "Building the ESP32 firmware"
    (cd "$ESP32_FIRMWARE" && cargo build --release)
}

build_pi_zero_2_w() {
    step "Cross compiling the runner for the Pi Zero 2 W"
    cargo zigbuild --release -p runner-linux --target "$PI_ZERO_2_W_TARGET"
}

main "$@"
