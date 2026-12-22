#!/bin/bash
export RUSTUP_HOME='D:\Linux\WinC\rustup'
export CARGO_HOME='D:\Linux\WinC\cargo'
export CARGO_TARGET_DIR='D:\Linux\WinC\target'
export PATH="/d/Linux/WinC/cargo/bin:$PATH"
cd /d/Linux/WinC/Winc
echo "=== fmt ==="
cargo fmt --all --check 2>&1; echo "FMT_EXIT=$?"
echo "=== test notebook+editor ==="
cargo test --locked -p winc-notebook -p winc-editor 2>&1 | tail -40
echo "TEST_EXIT=${PIPESTATUS[0]}"
