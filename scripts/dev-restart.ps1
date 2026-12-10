# 重新编译调试版并重启进程：Rust 改了用这个（前端改动由 Vite 热更新，不需要）。
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root
Get-Process hexbench-app -ErrorAction SilentlyContinue | Stop-Process -Force
Start-Sleep -Milliseconds 500
cargo build -p hexbench-app
if ($LASTEXITCODE -ne 0) { Write-Error "cargo build 失败"; exit 1 }
Start-Process -FilePath (Join-Path $root "target\debug\hexbench-app.exe") -WorkingDirectory $root
Write-Output "已重启调试版"
