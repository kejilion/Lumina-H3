@echo off
setlocal
cd /d "%~dp0" || exit /b 1
if not exist ".venv\Scripts\python.exe" (
    echo Run setup.cmd first.
    pause
    exit /b 1
)
".venv\Scripts\python.exe" -X utf8 manage_models.py %*
set "code=%errorlevel%"
if "%~1"=="" pause
exit /b %code%
