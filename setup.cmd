@echo off
setlocal
cd /d "%~dp0" || exit /b 1
if not exist ".venv\Scripts\python.exe" (
    py -3.13 -m venv .venv || goto :failed
)
".venv\Scripts\python.exe" -m pip install --disable-pip-version-check --only-binary=:all: -r requirements.txt || goto :failed
".venv\Scripts\python.exe" -c "import server" || goto :failed
echo Lumina UI installed. Run launch.cmd. See README.md for Tela and models.
exit /b 0
:failed
echo Setup failed. Check Python 3.13 x64, pip and the network.
if not defined LUMINA_NO_PAUSE pause
exit /b 1
