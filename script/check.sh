#!/usr/bin/env bash
set -euo pipefail

ESP32_TARGET=riscv32imc-unknown-none-elf
WASM_TARGET=wasm32-unknown-unknown
PI_ZERO_2_W_TARGET=aarch64-unknown-linux-musl
ESP32_FIRMWARE=crates/runner-esp32
EMBEDDED=crates/runner-embedded
ESP32_CRATES=(-p ui-protocol -p llm -p runner)
# The C3 has no atomic compare-and-swap. In the firmware esp-hal makes portable-atomic assume a
# single core; the crates linted on their own need to be told the same.
ESP32_LINT_FLAGS="--cfg portable_atomic_unsafe_assume_single_core"
MIN_COVERAGE=99
# The e2e crate is test code, the web page's browser bindings run only in a browser, and the patched
# crates are other people's code.
COVERAGE_IGNORED='crates/(e2e/|patched/|ui-web/src/(main\.rs|browser/))'

main() {
    cd "$(dirname "$0")/.."
    check_format
    lint_native
    lint_wasm
    lint_esp32
    check_docs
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
    (cd "$EMBEDDED" && cargo fmt -- --check)
}

lint_native() {
    step "Linting the workspace"
    cargo clippy --workspace --all-targets -- -D warnings
    cargo clippy -p runner-linux --features stub -- -D warnings
    (cd "$EMBEDDED" && cargo clippy --all-targets -- -D warnings)
}

lint_wasm() {
    step "Linting the page for wasm"
    cargo clippy -p ui-web --target "$WASM_TARGET" -- -D warnings
}

lint_esp32() {
    step "Linting the no_std crates for the ESP32"
    RUSTFLAGS="$ESP32_LINT_FLAGS" cargo clippy "${ESP32_CRATES[@]}" --target "$ESP32_TARGET" -- -D warnings
    RUSTFLAGS="$ESP32_LINT_FLAGS" cargo clippy -p llm -p runner --no-default-features --target "$ESP32_TARGET" -- -D warnings
    (cd "$ESP32_FIRMWARE" && cargo clippy --release -p runner-embedded -p runner-esp32 -- -D warnings)
    (cd "$ESP32_FIRMWARE" && cargo clippy --release -p runner-esp32 --features executor -- -D warnings)
}

check_docs() {
    step "Checking the docs and their links"
    # The `runner` binary and the `runner` library share a doc folder, so document the binary
    # first and let the library's docs win.
    RUSTDOCFLAGS="-D warnings" cargo doc -p runner-linux --no-deps --document-private-items
    RUSTDOCFLAGS="-D warnings" cargo doc --workspace --exclude runner-linux --no-deps --document-private-items
    (cd "$EMBEDDED" && RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --document-private-items)
    (cd "$ESP32_FIRMWARE" && RUSTDOCFLAGS="-D warnings" cargo doc --release --no-deps --document-private-items)
}

run_unit_tests_with_coverage() {
    step "Running the unit tests and checking coverage is at least $MIN_COVERAGE%"
    cargo llvm-cov --workspace --exclude e2e \
        --ignore-filename-regex "$COVERAGE_IGNORED" \
        --fail-under-lines "$MIN_COVERAGE" --fail-under-regions "$MIN_COVERAGE" \
        --show-missing-lines
    (cd "$EMBEDDED" && cargo llvm-cov --lib \
        --fail-under-lines "$MIN_COVERAGE" --fail-under-regions "$MIN_COVERAGE" \
        --show-missing-lines)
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
    (cd crates/ui-web && trunk build --release)
}

build_esp32() {
    step "Building the ESP32 firmware and checking it fits its partition"
    build_esp32_image runner-esp32.bin
    step "Building the ESP32 executor firmware and checking it is smaller"
    build_esp32_image runner-esp32-executor.bin --features executor
    local release="$ESP32_FIRMWARE/target/$ESP32_TARGET/release"
    if (( $(stat -c %s "$release/runner-esp32-executor.bin") >= $(stat -c %s "$release/runner-esp32.bin") )); then
        echo "The executor firmware is not smaller than the autonomous one: it exists to shrink the image."
        return 1
    fi
}

build_esp32_image() {
    local image=$1
    shift
    (cd "$ESP32_FIRMWARE" && cargo build --release "$@")
    (cd "$ESP32_FIRMWARE" && espflash save-image --chip esp32c3 \
        "target/$ESP32_TARGET/release/runner-esp32" "target/$ESP32_TARGET/release/$image")
    check_esp32_image_fits "$ESP32_FIRMWARE/target/$ESP32_TARGET/release/$image"
}

check_esp32_image_fits() {
    local image_bytes partition_bytes
    image_bytes=$(stat -c %s "$1")
    partition_bytes=$(( $(awk -F, '$1 == "factory" { gsub(/ /, "", $5); print $5 }' "$ESP32_FIRMWARE/partitions.csv") ))
    if (( image_bytes > partition_bytes )); then
        echo "The firmware is $image_bytes bytes, more than its $partition_bytes byte partition: shrink it or resize the partitions in $ESP32_FIRMWARE/partitions.csv."
        return 1
    fi
}

build_pi_zero_2_w() {
    step "Cross compiling the runner for the Pi Zero 2 W"
    cargo zigbuild --release -p runner-linux --target "$PI_ZERO_2_W_TARGET"
}

main "$@"
