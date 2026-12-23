$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot

Write-Host '== 安装 wasm32 target =='
rustup target add wasm32-unknown-unknown

Write-Host '== wasm-pack 构建 npm 包（--target web）=='
wasm-pack build --target web --out-dir pkg

Write-Host '== 同步 web 版 pkg 到 web/pkg（示例页自包含）=='
$webPkg = Join-Path $PSScriptRoot 'web\pkg'
if (Test-Path $webPkg) { Remove-Item -Recurse -Force $webPkg }
Copy-Item -Recurse -Force (Join-Path $PSScriptRoot 'pkg') $webPkg

Write-Host '== 完成：产物在 wasm/pkg，示例页用 wasm/web/pkg =='
