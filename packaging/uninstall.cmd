@echo off
rem winrust rt ui kit: full uninstall with preservation.
rem   1. turns the picker off (Windows' own open / save dialog again)
rem   2. runs this kit's WinRust.exe rollback --yes, removing every installed plugin in reverse order
rem   3. moves WinRust settings and leftover folders to %ProgramData%\winrust-old\<time> (nothing is hard-deleted)
rem Diagnostic logs stay in %ProgramData%\plugin-launcher so collect.cmd can include them.
setlocal enableextensions
set "PATH=%SystemRoot%\System32;%SystemRoot%;%SystemRoot%\System32\WindowsPowerShell\v1.0"
set "KIT=%~dp0"
set "LOGDIR=%ProgramData%\plugin-launcher"
set "LOG=%LOGDIR%\uninstall.log"
set "FAILS=0"
set "RUNS=0"

whoami /groups | find "S-1-16-12288" >nul
if errorlevel 1 goto noadmin
if not exist "%KIT%WinRust.exe" goto nokit

set "STAMP="
for /f "delims=" %%t in ('powershell -NoProfile -Command "Get-Date -Format yyyyMMdd-HHmmss"') do set "STAMP=%%t"
if not defined STAMP set "STAMP=%RANDOM%%RANDOM%"
set "OLD=%ProgramData%\winrust-old\%STAMP%"
if not exist "%LOGDIR%" mkdir "%LOGDIR%"
>>"%LOG%" echo.
>>"%LOG%" echo ===== full uninstall %STAMP% from %KIT%

echo this fully uninstalls WinRust and restores the Windows components recorded in its journal.
echo your WinRust settings and leftover folders go to:
echo   %OLD%
echo they are renamed, not hard-deleted. close WinRust's programs and every open or save dialog first.
echo.
echo important: if purge was used, apps it permanently removed cannot be restored by uninstall.
echo.
choice /c yn /m "fully uninstall WinRust"
if errorlevel 2 goto stopped
if not errorlevel 1 goto stopped

call :blank
call :say 1. picker off
set "PEXE=%KIT%picker\rust-picker.exe"
if not exist "%PEXE%" set "PEXE=%ProgramFiles%\rust-picker\rust-picker.exe"
if exist "%PEXE%" (
  start "" /wait "%PEXE%" --unregister
  if errorlevel 1 goto pickerfail
  call :say   picker unregistered
) else (
  call :say   no picker here
)

call :blank
call :say 2. removing every installed WinRust plugin with rollback --yes
call :winrust rollback --yes
if errorlevel 1 goto rollbackfail
rem Do not call this a completed removal while a payload executable is still installed.
set "LEFT="
for %%E in (
  "WinRust\WinRust.exe"
  "topbar\topbar.exe" "topbar\reshell.exe"
  "rust-explorer\rust-explorer.exe" "rust-explorer\rs-shell.exe"
  "rs-search\rs.exe" "rs-search\rs-launcher.exe"
  "rtaskmgr\rtaskmgr-win32.exe" "rtaskmgr\rs-du.exe" "rtaskmgr\debloat.exe"
  "rust-settings\rust-settings.exe" "winrust-disk\wiztree.exe" "photoview\photoview.exe"
  "wintools\wintools.exe" "debloat\debloat.exe" "purge\purge.exe" "winrust-files\rs-files.exe"
) do if exist "%ProgramFiles%\%%~E" (
  set "LEFT=1"
  call :say   remaining WinRust executable: "%%~E"
)
if defined LEFT goto rollbackfail

call :blank
call :say 3. settings and leftovers to %OLD%
call :aside "%ProgramData%\WinRust" programdata-WinRust
call :aside "%APPDATA%\WinRust" appdata-WinRust
call :aside "%APPDATA%\rust-explorer" appdata-rust-explorer
call :aside "%APPDATA%\topbar-taskband" appdata-topbar-taskband
if exist "%APPDATA%\topbar-*.txt" (
  if not exist "%OLD%\appdata-topbar" mkdir "%OLD%\appdata-topbar"
  move /y "%APPDATA%\topbar-*.txt" "%OLD%\appdata-topbar\" >nul 2>&1
  if exist "%APPDATA%\topbar-*.txt" (
    call :say   could not move all of %APPDATA%\topbar-*.txt
    set /a FAILS+=1
  ) else (
    call :say   moved %APPDATA%\topbar-*.txt
  )
)
call :aside "%LOCALAPPDATA%\WinRust" localappdata-WinRust
call :aside "%LOCALAPPDATA%\rs-shell" localappdata-rs-shell
call :aside "%LOCALAPPDATA%\rs-search" localappdata-rs-search
call :aside "%LOCALAPPDATA%\plugin-launcher" localappdata-plugin-launcher
rem Only WinRust's own paths. Never touch %ProgramFiles%\wiztree: it can be a real WizTree installation.
call :leftover WinRust WinRust.exe
call :leftover topbar topbar.exe
call :leftover rust-explorer rust-explorer.exe
call :leftover rs-search rs.exe
call :leftover rtaskmgr rtaskmgr-win32.exe
call :leftover rust-settings rust-settings.exe
call :leftover winrust-disk wiztree.exe
call :leftover photoview photoview.exe
call :leftover wintools wintools.exe
call :leftover debloat debloat.exe
call :leftover purge purge.exe
call :leftover winrust-files rs-files.exe
call :aside "%ProgramFiles%\rust-picker" programfiles-rust-picker
if not exist "%OLD%" call :say   nothing to move

call :blank
for /f "tokens=1,2,3" %%A in ('reg query "HKLM\SOFTWARE\Policies\Microsoft\Windows\EdgeUI" /v AllowEdgeSwipe 2^>nul') do (
  if /i "%%A %%B %%C"=="AllowEdgeSwipe REG_DWORD 0x0" (
    call :say Native Windows edge swipes are still disabled by policy.
    call :say If you used the WinRust edge test, run that same helper with its original backup, choose 2, and reboot.
  )
)
if "%FAILS%"=="0" (
  call :say WinRust is uninstalled. Your settings and any leftovers are preserved in %OLD%.
  echo diagnostic logs remain in %LOGDIR% for collect.cmd.
  pause
  exit /b 0
)
call :say WinRust was rolled back, but %FAILS% preserved item could not be moved. See above and %LOG%.
echo diagnostic logs remain in %LOGDIR% for collect.cmd.
pause
exit /b 1

:noadmin
echo please run this as administrator: right-click uninstall.cmd, run as administrator.
echo if that still says this: sign out and back in, then try again.
pause
exit /b 1

:nokit
echo WinRust.exe is not next to this file. unpack the whole kit, then run uninstall.cmd from there.
pause
exit /b 1

:stopped
echo nothing was uninstalled; settings were not moved.
pause
exit /b 0

:pickerfail
call :blank
call :say the picker could not be turned off. rollback was not run and settings were not moved.
call :say close every open and save dialog, then try again as administrator.
pause
exit /b 1

:rollbackfail
call :blank
call :say the rollback did not finish. The lines above say why; part of WinRust may remain installed.
call :say your settings were not moved. Do not delete leftover folders by hand.
call :say run collect.cmd from this kit and send its results folder for diagnosis.
pause
exit /b 1

rem ---- helpers
:winrust
set /a RUNS+=1
set "OUTF=%TEMP%\winrust-uninstall-%STAMP%-%RUNS%.txt"
"%KIT%WinRust.exe" %* >"%OUTF%" 2>&1
set "RC=%ERRORLEVEL%"
if not exist "%OUTF%" (
  call :say   WinRust.exe did not run: its output file could not be made
  exit /b 1
)
type "%OUTF%"
type "%OUTF%" >>"%LOG%"
call :say   exit code %RC%
exit /b %RC%

:leftover
if exist "%ProgramFiles%\%~1\%~2" (
  call :say   %ProgramFiles%\%~1 still has %~2 - left where it is
  set /a FAILS+=1
  exit /b 0
)
call :aside "%ProgramFiles%\%~1" programfiles-%~1
exit /b 0

:say
echo(%*
>>"%LOG%" echo(%*
exit /b 0

:blank
echo.
>>"%LOG%" echo.
exit /b 0

:aside
if not exist "%~1" exit /b 0
if not exist "%OLD%" mkdir "%OLD%"
move "%~1" "%OLD%\%~2" >nul 2>&1
if exist "%~1" (
  call :say   could not move %~1 - a program still has a file in it open
  set /a FAILS+=1
) else (
  call :say   moved %~1
)
exit /b 0
