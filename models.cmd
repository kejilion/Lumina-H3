@echo off
setlocal
cd /d "%~dp0" || exit /b 1
if not exist ".venv\Scripts\python.exe" (
    "%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -ExecutionPolicy Bypass -File "%~dp0install.ps1" -ModelToolsOnly
    if errorlevel 1 exit /b 1
)
".venv\Scripts\python.exe" -X utf8 manage_models.py %*
set "code=%errorlevel%"
if "%~1"=="" pause
exit /b %code%
