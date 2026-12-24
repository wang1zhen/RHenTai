#!/bin/sh
# Everything CI requires, in one command: formatting, lints, all tests, and the interface test.
set -eu
cd "$(dirname "$0")/.."
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
cargo test --locked -p rhentai-core --all-features
cargo test --locked -p rhentai -p rhentai-login
case "$(uname)" in
    Linux) exec scripts/e2e.sh --locked ;;
    # Elsewhere the interface test opens on the real desktop.
    *) exec cargo test --locked -p rhentai --features e2e --test e2e ;;
esac
