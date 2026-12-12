@echo off
setlocal
set "APP_DIR=%~dp0"
if not exist "%APP_DIR%IdealAntigravity.exe" (
  echo [Ideal Antigravity] Error: IdealAntigravity.exe not found in "%APP_DIR%".
  exit /b 1
)
start "" "%APP_DIR%IdealAntigravity.exe" %*
endlocal
