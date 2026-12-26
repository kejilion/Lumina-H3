@echo off
setlocal
cd /d "%~dp0" || exit /b 1
if not exist "lumina.exe" (
    echo Run setup.cmd first.
    if not defined LUMINA_NO_PAUSE pause
    exit /b 1
)
start "" "%~dp0lumina.exe" --open
if errorlevel 1 (
    if not defined LUMINA_NO_PAUSE pause
    exit /b 1
)
