#!/usr/bin/env bash
# Runs a Linux runner whose model is a fake that picks tools by keyword, with
# the web chat page (`script/demo.sh web`, the default) or the terminal chat
# (`script/demo.sh term`). Cleans everything up on Ctrl-C.
set -euo pipefail

cd "$(dirname "$0")/.."
echo "Building and starting the demo..."
exec cargo run --quiet -p e2e --bin demo -- "$@"
