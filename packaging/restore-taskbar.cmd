@echo off
rem Immediately stops the test bar and brings back Windows' taskbar. Does NOT uninstall the files.
setlocal
set "PATH=%SystemRoot%\System32;%SystemRoot%"
taskkill /f /im topbar.exe >nul 2>&1
if exist "%ProgramFiles%\topbar\topbar.exe" "%ProgramFiles%\topbar\topbar.exe" --restore
timeout /t 1 /nobreak >nul
tasklist /fi "imagename eq explorer.exe" | find /i "explorer.exe" >nul
if errorlevel 1 start "" explorer.exe
echo Stock Windows taskbar restored. The rust-explorer desktop replacement, if installed, is still active.
echo For the full stock Explorer desktop use uninstall-test.cmd. Start topbar again from Scheduled Task "topbar".
pause
exit /b 0
