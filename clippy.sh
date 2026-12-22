#!/bin/bash
export RUSTUP_HOME='D:\Linux\WinC\rustup'
export CARGO_HOME='D:\Linux\WinC\cargo'
export CARGO_TARGET_DIR='D:\Linux\WinC\target'
export PATH="/d/Linux/WinC/cargo/bin:$PATH"
cd /d/Linux/WinC/Winc
cargo clippy --locked -p winc-notebook -p winc-editor -p winc-app --all-targets -- -D warnings 2>&1
echo "EXIT=$?"
