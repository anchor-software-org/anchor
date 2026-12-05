#!/usr/bin/env bash
# Mirrors the Rust CI job in .github/workflows/ci-rust.yml.
# Runnable anywhere the system dependencies are present (devenv shell or Ubuntu CI).
set -euo pipefail

repo_root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)

echo "==> anchor-sdk (Rust)"
cargo test --manifest-path "$repo_root/anchor-sdk/rust/Cargo.toml" --lib --tests

echo "==> anchor-core"
cargo test --manifest-path "$repo_root/anchor-core/Cargo.toml"

echo "==> anchor-desktop (GPUI)"
cargo test --manifest-path "$repo_root/anchor-desktop/Cargo.toml" --lib --bins
