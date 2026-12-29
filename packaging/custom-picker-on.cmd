@echo off
rem Turns the xwnrt Open / Save / folder picker ON. The upstream companion is stopped, not deleted.
rem Files are staged under Program Files; registration uses rust-picker.exe's fixed --register mode.
rem Pure batch + native exes only. /q: no pause at the end.
setlocal
set "PATH=%SystemRoot%\System32;%SystemRoot%"
set "Q=%~1"
whoami /groups | find "S-1-16-12288" >nul
if errorlevel 1 (
  echo please run this as administrator ^(right-click -^> Run as administrator^).
  if /i not "%Q%"=="/q" pause
  exit /b 1
)
set "DEST=%ProgramFiles%\rust-picker"
if not exist "%DEST%" mkdir "%DEST%"
call :put rust-picker.exe
if errorlevel 1 goto copyfail
call :put winrust_picker.dll
if errorlevel 1 goto copyfail
"%DEST%\rust-picker.exe" --register
if errorlevel 1 goto registerfail
call "%~dp0picker-off.cmd" /q
"%DEST%\rust-picker.exe" --status
echo.
echo xwnrt picker ON: try Notepad -^> File -^> Open and File -^> Save As.
echo Upstream picker-on.cmd and its executable remain available for later use.
echo To turn this picker off: custom-picker-off.cmd or Settings -^> Taskbar -^> Shell extras.
if /i not "%Q%"=="/q" pause
exit /b 0

:registerfail
echo Could not register the xwnrt picker. See %ProgramData%\WinRust\picker-register.log.
if /i not "%Q%"=="/q" pause
exit /b 1

:copyfail
echo Could not copy the picker files. Close programs with an open or save dialog, then try again.
if /i not "%Q%"=="/q" pause
exit /b 1

rem A loaded DLL can be renamed even while a program keeps it mapped; the new copy is used next time.
:put
copy /y "%~dp0picker\%~1" "%DEST%\" >nul 2>&1
if not errorlevel 1 exit /b 0
set "AS=%~1.old-%RANDOM%"
ren "%DEST%\%~1" "%AS%" >nul 2>&1
if errorlevel 1 exit /b 1
echo The old %~1 was in use: renamed to %AS% - you can delete it later.
copy /y "%~dp0picker\%~1" "%DEST%\" >nul 2>&1
exit /b
