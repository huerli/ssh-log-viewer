#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
if [[ ! -d node_modules ]]; then
  echo "请先在本目录运行 pnpm install（或 npm install）。" >&2
  exit 1
fi
pnpm run build
cargo build --profile release-fast --manifest-path src-tauri/Cargo.toml
exec "./src-tauri/target/release-fast/ssh-log-viewer" "$@"
