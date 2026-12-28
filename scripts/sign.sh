#!/bin/sh
# Builds the release binary and signs it so that it may use the Hypervisor framework.
set -eu
cd "$(dirname "$0")/.."
cargo build --release
codesign -s - --entitlements hypervisor.entitlements -f target/release/forkable-microvm
