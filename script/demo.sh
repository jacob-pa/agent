#!/usr/bin/env bash
# Serves the chat page on a Linux runner whose model is a fake that picks tools by keyword.
# Prints the address to open, and cleans everything up on Ctrl-C.
set -euo pipefail

cd "$(dirname "$0")/.."
exec cargo run --quiet -p e2e --bin demo
