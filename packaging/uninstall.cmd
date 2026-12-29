@echo off
rem Cleanly uninstalls xwnrt 0.9.0 and restores the stock Windows shell:
rem   1. unregisters the custom file picker and stops the upstream companion
rem   2. runs WinRust.exe rollback --yes to remove installed components and tasks
rem   3. restores explorer.exe if not running
rem User settings in %APPDATA% are preserved. Pure batch + native exes only.
setlocal enableextensions
set "PATH=%SystemRoot%\System32;%SystemRoot%"
set "KIT=%~dp0"

whoami /groups | find "S-1-16-12288" >nul
if errorlevel 1 (
  echo Please right-click uninstall.cmd and choose "Run as administrator".
  pause
  exit /b 1
)

choice /c yn /m "Uninstall xwnrt 0.9.0 and restore the stock Windows shell"
if errorlevel 2 (
  echo Nothing changed.
  pause
  exit /b 0
)

call "%KIT%custom-picker-off.cmd" /q
if errorlevel 1 (
  echo Could not turn off the custom file picker, so rollback was stopped.
  echo Close programs with open/save dialogs, run custom-picker-off.cmd as administrator, then retry.
  pause
  exit /b 1
)
call "%KIT%picker-off.cmd" /q

if exist "%KIT%WinRust.exe" (
  "%KIT%WinRust.exe" rollback --yes
)
if exist "%ProgramFiles%\topbar\topbar.exe" (
  taskkill /f /im topbar.exe >nul 2>&1
  "%ProgramFiles%\topbar\topbar.exe" --restore >nul 2>&1
)
schtasks /Delete /TN "WinRust-update" /F >nul 2>&1
schtasks /Delete /TN "topbar" /F >nul 2>&1
schtasks /Delete /TN "reshell" /F >nul 2>&1
ver | findstr /l /c:".15035" >nul
if not errorlevel 1 reg delete "HKLM\SOFTWARE\Policies\Microsoft\Windows\EdgeUI" /v AllowEdgeSwipe /f >nul 2>&1
taskkill /f /im reshell.exe >nul 2>&1
tasklist /fi "imagename eq explorer.exe" | find /i "explorer.exe" >nul
if errorlevel 1 start "" explorer.exe

echo.
echo Uninstall finished. Settings in %APPDATA% and %ProgramData%\WinRust were left untouched.
pause
exit /b 0
