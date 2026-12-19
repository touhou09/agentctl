#!/bin/sh
# Local CI entry point: runs every required check on the current checkout.
set -eu
cd "$(dirname "$0")/.."

dirty=
[ -z "$(git status --porcelain)" ] || dirty=' (with uncommitted changes)'
revision="$(git rev-parse HEAD)$dirty"
echo "local CI: checking $revision"

# Comparing with the empty tree checks every tracked file, not only recent edits.
git diff --check "$(git hash-object -t tree /dev/null)"
cargo +stable fmt --all -- --check
cargo +stable clippy --all-targets --all-features --locked -- -D warnings
cargo +stable test --all-targets --all-features --locked
cargo +stable build --locked
cargo +stable run --quiet --locked -- mcp --stdio --fixture \
  < examples/mcp-session.jsonl > /dev/null

echo "local CI: passed $revision"
