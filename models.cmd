@echo off
setlocal
cd /d "%~dp0" || exit /b 1
if not exist "lumina-models.exe" (
    "%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -ExecutionPolicy Bypass -File "%~dp0install.ps1" -ModelToolsOnly
    if errorlevel 1 exit /b 1
)
"lumina-models.exe" %*
set "code=%errorlevel%"
if "%~1"=="" pause
exit /b %code%
