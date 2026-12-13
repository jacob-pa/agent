#!/usr/bin/env bash
# Builds the ESP32-C3 runner, flashes it to the board on USB and opens the terminal chat with it.
#
#   script/deploy-esp32.sh            # build, flash and chat
#   script/deploy-esp32.sh --connect  # chat with the chip already running, at its last address
#
# The secrets are read from the environment, or from ~/.config/agent/esp32.env (or the file
# ESP32_ENV names) with lines such as `WIFI_SSID=...`; that file lives outside the repo, so it is
# never committed and every worktree finds it. They are embedded in the image (see
# crates/runner-esp32/src/main.rs): WIFI_SSID, WIFI_PASSWORD and the provider's <PROVIDER>_API_KEY,
# following `provider` in package/esp32.toml. Unless <PROVIDER>_CA_CERT names one, the root
# certificate the chip checks the API against is fetched from the API host and checked against
# this machine's trusted roots. Under WSL the board, plugged into Windows, is shared into WSL with
# usbipd-win: binding it the first time asks Windows for administrator rights.
# The chip's serial log is kept in a file while the chat runs, and the chip keeps running after.
# Its address is saved, so --connect reattaches without flashing, which would restart the chip and
# lose its session. DHCP may give it another address after a restart: then deploy again.
set -euo pipefail

ESP32_TARGET=riscv32imc-unknown-none-elf
ESP32_FIRMWARE=crates/runner-esp32
ESP32_TOML=package/esp32.toml
ESPRESSIF_USB_VENDOR=303a
BOOT_TIMEOUT_SECONDS=120
ENV_FILE=${ESP32_ENV:-${XDG_CONFIG_HOME:-$HOME/.config}/agent/esp32.env}
URL_FILE=${XDG_CACHE_HOME:-$HOME/.cache}/agent/esp32-runner-url

main() {
    cd "$(dirname "$0")/.."
    case "${1:-}" in
        "") deploy ;;
        --connect) connect ;;
        *) echo "usage: script/deploy-esp32.sh [--connect]" >&2; exit 2 ;;
    esac
}

connect() {
    local url
    url=$(saved_runner_url)
    chat "$url"
}

deploy() {
    load_env_file
    check_secrets
    provide_ca_certificate
    trap stop_background_jobs EXIT
    local port elf log url
    keep_board_attached
    port=$(wait_for_serial_port)
    elf=$(build_firmware)
    log=$(mktemp -t runner-esp32-XXXXXX.log)
    flash "$port" "$elf"
    log_serial "$port" "$log"
    url=$(wait_for_runner_url "$log")
    save_runner_url "$url"
    echo "Runner up at $url; the chip's serial log is in $log."
    chat "$url"
}

stop_background_jobs() {
    local pid
    for pid in $(jobs -p); do
        pkill -P "$pid" 2>/dev/null || true
        kill "$pid" 2>/dev/null || true
    done
}

# Variables already set win, so one can be overridden for a single run.
load_env_file() {
    if [[ ! -f "$ENV_FILE" ]]; then
        return
    fi
    local name value
    while IFS='=' read -r name value; do
        if [[ "$name" =~ ^[A-Z_][A-Z0-9_]*$ && -z "${!name:-}" ]]; then
            export "$name=$(unquote "$value")"
        fi
    done <"$ENV_FILE"
}

# Spaces around a value, and a Windows line ending, are dropped; quote a value to keep its own.
unquote() {
    local value="$1"
    value=${value%$'\r'}
    value="${value#"${value%%[![:space:]]*}"}"
    value="${value%"${value##*[![:space:]]}"}"
    if [[ "$value" =~ ^\"(.*)\"$ || "$value" =~ ^\'(.*)\'$ ]]; then
        value=${BASH_REMATCH[1]}
    fi
    echo "$value"
}

check_secrets() {
    local provider missing=()
    provider=$(configured_provider | tr '[:lower:]' '[:upper:]')
    for name in WIFI_SSID WIFI_PASSWORD "${provider}_API_KEY"; do
        [[ -n "${!name:-}" ]] || missing+=("$name")
    done
    if (( ${#missing[@]} )); then
        echo "Set ${missing[*]} in $ENV_FILE or the environment: they are built into the firmware." >&2
        exit 1
    fi
}

configured_provider() {
    local provider
    provider=$(sed -n 's/^provider *= *"\(.*\)".*/\1/p' "$ESP32_TOML")
    echo "${provider:-anthropic}"
}

provide_ca_certificate() {
    local provider variable der
    provider=$(configured_provider)
    variable="$(echo "$provider" | tr '[:lower:]' '[:upper:]')_CA_CERT"
    if [[ -n "${!variable:-}" ]]; then
        return
    fi
    der="$PWD/$ESP32_FIRMWARE/target/$provider-ca.der"
    mkdir -p "$(dirname "$der")"
    fetch_root_certificate "$(api_host "$provider")" "$der"
    export "$variable=$der"
}

api_host() {
    local base
    base=$(sed -n 's/^api_base *= *"\(.*\)".*/\1/p' "$ESP32_TOML")
    case "${base:-$1}" in
        anthropic) base=https://api.anthropic.com ;;
        openai) base=https://api.openai.com ;;
        gemini) base=https://generativelanguage.googleapis.com ;;
    esac
    base=${base#*://}
    echo "${base%%/*}"
}

# The chip trusts one certificate and checks that it signed the last one the server sends. That is
# often cross-signed by an older root that trust stores have since dropped, so the anchor is that
# certificate's issuer, downloaded from the address the certificate names and kept only if it
# signed it. The download needs no trust of its own: openssl has verified the chain first.
fetch_root_certificate() {
    local host="$1" der="$2" last issuer
    echo "Fetching the root certificate of $host..." >&2
    last=$(openssl s_client -connect "$host:443" -servername "$host" -showcerts \
        -verify_return_error </dev/null 2>/dev/null | last_certificate)
    if [[ -z "$last" ]]; then
        echo "Could not verify $host's certificate chain: set its <PROVIDER>_CA_CERT yourself." >&2
        exit 1
    fi
    issuer=$(issuer_of "$last")
    check_signed_by "$last" "$issuer"
    openssl x509 -outform der -out "$der" <<<"$issuer"
}

last_certificate() {
    awk '/BEGIN CERTIFICATE/ { block = "" } { block = block $0 "\n" } /END CERTIFICATE/ { last = block } END { printf "%s", last }'
}

issuer_of() {
    local url
    url=$(openssl x509 -noout -ext authorityInfoAccess <<<"$1" | sed -n 's/.*CA Issuers - URI://p' | head -n 1)
    if [[ -z "$url" ]]; then
        echo "$1"
        return
    fi
    curl --fail --silent --show-error "$url" | openssl x509 -inform der
}

check_signed_by() {
    local issuer_file
    issuer_file=$(mktemp)
    echo "$2" >"$issuer_file"
    if ! openssl verify -no-CApath -no-CAstore -partial_chain -CAfile "$issuer_file" <<<"$1" >/dev/null; then
        rm -f "$issuer_file"
        echo "The downloaded root did not sign the server's certificate." >&2
        exit 1
    fi
    rm -f "$issuer_file"
}

# A reset re-plugs the chip's USB port, which usbipd takes as a disconnect, so the board is attached
# with --auto-attach. That runs a helper inside WSL, as root, which keeps the board attached until
# WSL shuts down, so a later run finds it and reuses it.
keep_board_attached() {
    if ! command -v usbipd.exe >/dev/null; then
        return
    fi
    local line busid
    line=$(usbipd.exe list | tr -d '\r' | grep -i " $ESPRESSIF_USB_VENDOR:" | head -n 1) || true
    if [[ -z "$line" ]]; then
        echo "No ESP32 found on Windows' USB: plug the board in." >&2
        exit 1
    fi
    busid=${line%% *}
    if pgrep -f "usbip-auto-attach .*--busid $busid" >/dev/null; then
        return
    fi
    if [[ "$line" == *"Not shared"* ]]; then
        bind_board "$busid"
    fi
    echo "Attaching the board (USB $busid) to WSL..." >&2
    USBIPD_LOG=$(mktemp -t usbipd-XXXXXX.log)
    usbipd.exe attach --wsl --busid "$busid" --auto-attach </dev/null >"$USBIPD_LOG" 2>&1 &
}

# Sharing a device needs administrator rights once; attaching it afterwards does not.
bind_board() {
    echo "Sharing the board (USB $1) with WSL: accept Windows' administrator prompt." >&2
    powershell.exe -NoProfile -Command \
        "Start-Process usbipd -Verb RunAs -Wait -WindowStyle Hidden -ArgumentList 'bind','--busid','$1'"
}

wait_for_serial_port() {
    local port
    for _ in $(seq 60); do
        port=$(ls /dev/ttyACM* /dev/ttyUSB* 2>/dev/null | head -n 1) || true
        if [[ -n "$port" ]]; then
            echo "$port"
            return
        fi
        sleep 0.5
    done
    echo "The board has no serial port in /dev: is it plugged in?" >&2
    if [[ -n "${USBIPD_LOG:-}" ]]; then
        tr -d '\r' <"$USBIPD_LOG" >&2
    fi
    exit 1
}

build_firmware() {
    echo "Building the firmware..." >&2
    (cd "$ESP32_FIRMWARE" && cargo build --release >&2)
    echo "$PWD/$ESP32_FIRMWARE/target/$ESP32_TARGET/release/runner-esp32"
}

# espflash reads the partition table from the crate's espflash.toml, so it runs from there.
flash() {
    echo "Flashing $1..." >&2
    (cd "$ESP32_FIRMWARE" && espflash flash --chip esp32c3 --port "$1" --non-interactive "$2" >&2)
}

# espflash's own monitor gives up when the port goes away on reset, so the port is read directly
# and reopened whenever it comes back, until the script exits.
log_serial() {
    local port="$1" log="$2"
    while :; do
        if [[ -e "$port" ]] && stty -F "$port" raw -echo 2>/dev/null; then
            cat "$port" 2>/dev/null || true
        fi
        sleep 0.2
    done >"$log" &
}

wait_for_runner_url() {
    local log="$1" url
    for _ in $(seq "$BOOT_TIMEOUT_SECONDS"); do
        url=$(grep -o 'ws://[0-9.]*:[0-9]*/ws' "$log" | tail -n 1) || true
        if [[ -n "$url" ]]; then
            echo "$url"
            return
        fi
        sleep 1
    done
    echo "The runner did not report its address; its log:" >&2
    tail -n 40 "$log" >&2
    exit 1
}

save_runner_url() {
    mkdir -p "$(dirname "$URL_FILE")"
    echo "$1" >"$URL_FILE"
}

saved_runner_url() {
    if [[ ! -f "$URL_FILE" ]]; then
        echo "No chip deployed yet: run script/deploy-esp32.sh without --connect first." >&2
        exit 1
    fi
    cat "$URL_FILE"
}

chat() {
    local config
    config=$(mktemp -t ui-esp32-XXXXXX.toml)
    printf '[ui]\nlisten = "127.0.0.1:7800"\nrunner_url = "%s"\nstatic_dir = "dist"\n' "$1" >"$config"
    cargo run --quiet --release --bin ui-linux -- --config "$config" chat
}

main "$@"
