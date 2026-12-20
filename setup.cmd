@echo off
setlocal
cd /d "%~dp0" || exit /b 1
for %%a in (%*) do if /i "%%~a"=="-NonInteractive" set LUMINA_NO_PAUSE=1
"%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -ExecutionPolicy Bypass -File "%~dp0install.ps1" %*
set "rc=%errorlevel%"
if not defined LUMINA_NO_PAUSE pause
exit /b %rc%
