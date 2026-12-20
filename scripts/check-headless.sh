#!/usr/bin/env bash
# Build the headless crates and fail if any of them depends on the desktop or a webview.
set -euo pipefail
cd "$(dirname "$0")/.."

# Without `-p`, cargo selects the workspace's headless default members.
cargo build --locked

tree=$(cargo tree --locked --edges normal,build --prefix none)
if grep -E '^(tauri|wry|tao|webkit2gtk|javascriptcore|gtk|overclock-desktop)' <<<"$tree"; then
  echo "the headless crates must not depend on the packages above" >&2
  exit 1
fi

cargo run --locked -p overclock -- --version
