@echo off
rem Stops only the upstream winrust-picker companion and removes its logon Run entry.
rem The xwnrt picker's registration is controlled separately by custom-picker-off.cmd / Settings.
rem Pure batch + native exes only. /q: no pause at the end.
setlocal
set "PATH=%SystemRoot%\System32;%SystemRoot%"
set "Q=%~1"
set "SRC=%~dp0picker\winrust-picker.exe"
if exist "%SRC%" "%SRC%" --stop >nul 2>&1
timeout /t 2 /nobreak >nul
tasklist /fi "imagename eq winrust-picker.exe" | find /i "winrust-picker.exe" >nul && taskkill /f /im winrust-picker.exe >nul 2>&1
reg delete "HKCU\Software\Microsoft\Windows\CurrentVersion\Run" /v "WinRustPicker" /f >nul 2>&1
echo Upstream picker companion stopped. The xwnrt picker registration, if any, was left unchanged.
if /i not "%Q%"=="/q" pause
exit /b 0
