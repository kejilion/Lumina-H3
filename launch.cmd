@echo off
setlocal
cd /d "%~dp0" || exit /b 1
if not exist ".venv\Scripts\python.exe" (
    echo Run setup.cmd first.
    if not defined LUMINA_NO_PAUSE pause
    exit /b 1
)
set "PYTHONUTF8=1"
".venv\Scripts\python.exe" -X utf8 server.py --open
if errorlevel 1 (
    if not defined LUMINA_NO_PAUSE pause
    exit /b 1
)
