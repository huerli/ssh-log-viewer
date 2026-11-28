@echo off
setlocal
cd /d "%~dp0" || exit /b 1
set "SSH_LOG_VIEWER_EXE=%~dp0src-tauri\target\release-fast\ssh-log-viewer.exe"

powershell.exe -NoProfile -NonInteractive -Command "if (Get-Process -Name ssh-log-viewer -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $env:SSH_LOG_VIEWER_EXE }) { exit 1 }; exit 0"
if errorlevel 1 (
  echo SSH Log Viewer is already running from this build. Close its window before rebuilding.
  exit /b 1
)

if not exist "node_modules\" (
  echo Run pnpm install in this directory first.
  exit /b 1
)
call pnpm run build || exit /b 1
cargo build --profile release-fast --manifest-path src-tauri\Cargo.toml || exit /b 1
start "" "%SSH_LOG_VIEWER_EXE%" %*
exit /b %errorlevel%
