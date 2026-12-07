@echo off
cd /d "%~dp0src-tauri"
echo Building OpenMusic. The first build takes a few minutes.
cargo run --release
if errorlevel 1 pause
