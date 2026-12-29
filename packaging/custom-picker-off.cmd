@echo off
rem Turns the xwnrt picker OFF and restores Windows' own Open / Save dialogs. Files are kept.
rem Does not start or delete the upstream companion; picker-on.cmd remains available separately.
rem Pure batch + native exes only. /q: no pause at the end.
setlocal
set "PATH=%SystemRoot%\System32;%SystemRoot%"
set "Q=%~1"
whoami /groups | find "S-1-16-12288" >nul
if errorlevel 1 (
  echo please run this as administrator.
  if /i not "%Q%"=="/q" pause
  exit /b 1
)
set "EXE=%ProgramFiles%\rust-picker\rust-picker.exe"
if not exist "%EXE%" set "EXE=%~dp0picker\rust-picker.exe"
if not exist "%EXE%" (
  echo rust-picker.exe is missing. Re-extract the kit.
  if /i not "%Q%"=="/q" pause
  exit /b 1
)
"%EXE%" --unregister
if errorlevel 1 (
  echo Could not fully remove the xwnrt picker registration. See %ProgramData%\WinRust\picker-register.log.
  if /i not "%Q%"=="/q" pause
  exit /b 1
)
"%EXE%" --status
echo xwnrt picker OFF. Programs opened from now on use Windows' own dialogs.
if /i not "%Q%"=="/q" pause
exit /b 0
