#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"

echo '== 安装 wasm32 target =='
rustup target add wasm32-unknown-unknown

echo '== wasm-pack 构建 npm 包（--target web）=='
wasm-pack build --target web --out-dir pkg

echo '== 同步 web 版 pkg 到 web/pkg（示例页自包含）=='
rm -rf web/pkg
cp -r pkg web/pkg

echo '== 完成：产物在 wasm/pkg，示例页用 wasm/web/pkg =='
