@echo off
rem Installs xwnrt 0.9.0 (Windows 11 x64 / Windows 10 ARM32 Build 15035):
rem   1. turns optional file pickers OFF if previously registered
rem   2. rolls back any previously installed WinRust/xwnrt and verifies removal
rem   3. moves old settings and leftovers to a timestamped backup folder (nothing deleted)
rem   4. installs the full xwnrt 0.9.0 suite with recommended defaults
rem Pure batch + native exes only.
setlocal enableextensions
set "PATH=%SystemRoot%\System32;%SystemRoot%"
set "KIT=%~dp0"
set "LOGDIR=%ProgramData%\plugin-launcher"
set "LOG=%LOGDIR%\install-0.9.0.log"

rem Build a locale-safe alphanumeric timestamp (strips /, \, :, ., comma, and spaces on all Windows locales)
set "STAMP=%DATE%-%TIME%-%RANDOM%"
set "STAMP=%STAMP:/=%"
set "STAMP=%STAMP:\=%"
set "STAMP=%STAMP::=%"
set "STAMP=%STAMP:.=%"
set "STAMP=%STAMP:,=%"
set "STAMP=%STAMP: =%"
if not defined STAMP set "STAMP=%RANDOM%"

set "OLD=%ProgramData%\winrust-old\%STAMP%"
set "RUNS=0"

whoami /groups | find "S-1-16-12288" >nul
if errorlevel 1 (
  echo Please right-click install.cmd and choose "Run as administrator".
  pause
  exit /b 1
)
if not exist "%KIT%WinRust.exe" (
  echo WinRust.exe is missing next to this script. Extract the whole archive first.
  pause
  exit /b 1
)
if not exist "%LOGDIR%" mkdir "%LOGDIR%" >nul 2>&1
if not defined TEMP set "TEMP=%LOGDIR%"
if not exist "%TEMP%" mkdir "%TEMP%" >nul 2>&1
>>"%LOG%" echo.
>>"%LOG%" echo ===== xwnrt 0.9.0 install %STAMP% from %KIT%

echo This installs xwnrt 0.9.0:
echo   rust-search    - NTFS File Search (Alt+Space + Search charm backend)
echo   rtaskmgr-win32 - Task Manager
echo   topbar         - Taskbar, GPU Start (8.1 / 10 / 11 / 7) and Charms
echo   rust-explorer  - File Explorer replacement and desktop shell overlay
echo   wiztree        - Disk analysis
echo   photoview      - Photo viewer
echo   rust-settings  - Settings
echo   rust-shortcuts - Shortcuts
echo   wintools       - Notepad, Calculator, Regedit, Event Viewer and tools
echo.
echo Any previously installed WinRust/xwnrt is rolled back first. Old settings,
echo Start tiles and pinned items are MOVED (not deleted) to:
echo   %OLD%
echo.
echo NOTE: The stock Windows taskbar and Explorer shell will be replaced while
echo xwnrt is installed. Run uninstall.cmd as administrator at any time to restore
echo the stock Windows shell.
echo.
echo Defaults enabled:
echo   - GPU-accelerated Start (configurable in Settings -^> Taskbar)
echo   - Windows 11-style right-click context menu
echo   - Custom xwnrt file picker (with a "Windows dialog" button inside)
echo   - Auto-update OFF
echo.
choice /c yn /m "Install xwnrt 0.9.0"
if errorlevel 2 (
  echo Nothing changed.
  pause
  exit /b 0
)

call :blank
call :say 1. Turning optional file pickers OFF before rollback
set "CUSTOM_PICKER="
if exist "%ProgramFiles%\rust-picker\rust-picker.exe" set "CUSTOM_PICKER=1"
reg query "HKLM\SOFTWARE\Classes\CLSID\{DC1C5A9C-E88A-4dde-A5A1-60F82A20AEF7}\TreatAs" >nul 2>&1
if not errorlevel 1 set "CUSTOM_PICKER=1"
reg query "HKLM\SOFTWARE\Classes\CLSID\{C0B4E2F3-BA21-4773-8DBA-335EC946EB8B}\TreatAs" >nul 2>&1
if not errorlevel 1 set "CUSTOM_PICKER=1"
if defined CUSTOM_PICKER (
  cmd /d /c ""%KIT%custom-picker-off.cmd" /q" >>"%LOG%" 2>&1
  if errorlevel 1 goto pickerfail
) else (
  call :say   No previous custom file picker registered
)
cmd /d /c ""%KIT%picker-off.cmd" /q" >>"%LOG%" 2>&1
if errorlevel 1 goto pickerfail

call :blank
call :say 2. Rolling back any previous installation
call :winrust rollback --yes
if errorlevel 1 goto rollbackfail
set "LEFT="
for %%E in ("topbar\topbar.exe" "rust-explorer\rust-explorer.exe" "rust-explorer\rs-shell.exe" "rs-search\rs.exe" "rtaskmgr\Task manager.exe" "rtaskmgr\rtaskmgr-win32.exe" "rust-settings\rust-settings.exe" "rust-shortcuts\rust-shortcuts.exe" "winrust-disk\wiztree.exe" "photoview\photoview.exe" "wintools\wintools.exe" "debloat\debloat.exe" "purge\purge.exe" "winrust-files\rs-files.exe") do (
  if exist "%ProgramFiles%\%%~E" (
    set "LEFT=1"
    call :say   Removal check failed: %ProgramFiles%\%%~E still exists
  )
)
if defined LEFT goto rollbackfail

call :blank
call :say 3. Moving old settings and leftovers to %OLD%
call :leftover topbar topbar.exe
call :leftover rust-explorer rust-explorer.exe
call :leftover rs-search rs.exe
call :leftover rtaskmgr rtaskmgr-win32.exe
call :leftover rust-settings rust-settings.exe
call :leftover rust-shortcuts rust-shortcuts.exe
call :leftover winrust-disk wiztree.exe
call :leftover photoview photoview.exe
call :leftover wintools wintools.exe
call :leftover debloat debloat.exe
call :leftover purge purge.exe
call :leftover winrust-files rs-files.exe
call :leftover WinRust WinRust.exe
call :aside "%ProgramFiles%\rust-picker" programfiles-rust-picker
if defined MOVE_FAILED goto movefail
call :aside "%ProgramData%\WinRust" programdata-WinRust
call :aside "%APPDATA%\WinRust" appdata-WinRust
call :aside "%APPDATA%\rust-explorer" appdata-rust-explorer
call :aside "%APPDATA%\topbar-taskband" appdata-topbar-taskband
if exist "%APPDATA%\winrust-glass.txt" call :aside "%APPDATA%\winrust-glass.txt" appdata-winrust-glass.txt
if exist "%APPDATA%\glass.txt" call :aside "%APPDATA%\glass.txt" appdata-glass.txt
reg delete "HKCU\Software\rs-shell" /v NativeDesktop /f >>"%LOG%" 2>&1
reg delete "HKCU\Software\rs-shell" /v WarmShell /f >>"%LOG%" 2>&1
if exist "%APPDATA%\topbar-*.txt" (
  if not exist "%OLD%\appdata-topbar" mkdir "%OLD%\appdata-topbar" >nul 2>&1
  move /y "%APPDATA%\topbar-*.txt" "%OLD%\appdata-topbar\" >nul 2>&1
  if exist "%APPDATA%\topbar-*.txt" (
    call :say   Could not move all of %APPDATA%\topbar-*.txt
    set "MOVE_FAILED=1"
  ) else (
    call :say   Moved %APPDATA%\topbar-*.txt
  )
)
call :aside "%LOCALAPPDATA%\WinRust" localappdata-WinRust
call :aside "%LOCALAPPDATA%\rs-shell" localappdata-rs-shell
call :aside "%LOCALAPPDATA%\rs-search" localappdata-rs-search
call :aside "%LOCALAPPDATA%\plugin-launcher" localappdata-plugin-launcher
if defined MOVE_FAILED goto movefail
if not exist "%OLD%" call :say   Fresh system: no old settings or leftovers to move

call :blank
call :say 4. Installing xwnrt 0.9.0 suite
call :winrust install rust-search rtaskmgr-win32 topbar rust-explorer wiztree photoview rust-settings rust-shortcuts wintools --yes
if errorlevel 1 goto installfail

call :blank
call :say 5. Applying recommended defaults
"%KIT%WinRust.exe" autoupdate off >>"%LOG%" 2>&1
schtasks /Change /TN "WinRust-update" /DISABLE >>"%LOG%" 2>&1
schtasks /Delete /TN "WinRust-update" /F >>"%LOG%" 2>&1
for %%F in (topbar-tile-start.txt topbar-charms-bar.txt topbar-charm-switcher.txt topbar-shell-menus.txt topbar-window-blur.txt topbar-explorer-menus.txt) do >"%APPDATA%\%%F" echo 1
del /f /q "%APPDATA%\topbar-start-gpu.txt" >nul 2>&1
ver | findstr /l /c:".15035" >nul
if not errorlevel 1 (
  reg add "HKLM\SOFTWARE\Policies\Microsoft\Windows\EdgeUI" /v AllowEdgeSwipe /t REG_DWORD /d 0 /f >>"%LOG%" 2>&1
  call :say   Windows 10 15035: disabled native edge swipes ^(Task View / Action Center^) for WinRust touch charms
  reg query "HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System" /v EnableLUA 2>nul | findstr /r /c:"0x1$" >nul
  if not errorlevel 1 (
    reg add "HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System" /v EnableLUA /t REG_DWORD /d 0 /f >>"%LOG%" 2>&1
    call :say   Windows 10 15035: set EnableLUA=0 ^(Build 15035 ARM32 UAC returns parameter-incorrect when EnableLUA=1; takes effect after restart^)
  )
)
call :say   xwnrt shell switches and Windows 11-style context menu ON; GPU Start ON

set "PICKER_DEST=%ProgramFiles%\rust-picker"
set "PICKER_STAGE_FAILED="
if not exist "%PICKER_DEST%" mkdir "%PICKER_DEST%" >nul 2>&1
for %%F in (rust-picker.exe winrust_picker.dll) do (
  copy /y "%KIT%picker\%%F" "%PICKER_DEST%\" >nul 2>&1
  if errorlevel 1 set "PICKER_STAGE_FAILED=1"
)
if defined PICKER_STAGE_FAILED (
  call :say   WARNING: custom file picker staging failed; registration remains OFF
) else (
  call :say   Registering custom xwnrt file picker
  "%PICKER_DEST%\rust-picker.exe" --register >>"%LOG%" 2>&1
  if errorlevel 1 (
    call :say   WARNING: custom file picker registration failed; see %ProgramData%\WinRust\picker-register.log
  ) else (
    call :say   Custom xwnrt file picker registered ON
  )
)
call :builds

echo --- Restarting topbar...
call :restart_bar

echo.
echo xwnrt 0.9.0 installation complete.
echo Previous data (if any) was backed up to: %OLD%
echo Install log: %LOG%
echo.
echo Open Settings by right-clicking the taskbar -^> Settings.
echo To uninstall cleanly and restore the stock Windows shell, run uninstall.cmd as administrator.
echo.
pause
exit /b 0

:pickerfail
call :blank
call :say A file picker could not be turned OFF. Rollback did not run and settings were not moved.
call :say Close any open/save dialogs, then retry as administrator. See %LOG%.
pause
exit /b 1

:rollbackfail
call :blank
call :say Rollback failed or an installed program still exists. Settings were NOT moved.
call :say Close any running xwnrt/WinRust programs and retry, or run uninstall.cmd. See %LOG%.
pause
exit /b 1

:movefail
call :blank
call :say Some old settings or leftovers could not be moved. Install was stopped.
call :say Close programs using those files and retry. Nothing in %OLD% was deleted.
pause
exit /b 1

:installfail
call :blank
call :say Install reported an error. Run uninstall.cmd as administrator to restore stock Windows.
call :say If no taskbar is visible, press Ctrl+Alt+Del, open Task Manager, and run explorer.exe.
pause
exit /b 1

:winrust
set /a RUNS+=1
set "OUTF=%LOGDIR%\xwnrt-run-%STAMP%-%RUNS%.txt"
"%KIT%WinRust.exe" %* >"%OUTF%" 2>&1
set "RC=%ERRORLEVEL%"
if not exist "%OUTF%" (
  call :say   WinRust.exe did not run: output file could not be created at %OUTF%
  exit /b 1
)
type "%OUTF%"
type "%OUTF%" >>"%LOG%"
del /f /q "%OUTF%" >nul 2>&1
call :say   exit code %RC%
exit /b %RC%

:aside
if not exist "%~1" exit /b 0
if not exist "%OLD%" mkdir "%OLD%" >nul 2>&1
move "%~1" "%OLD%\%~2" >nul 2>&1
if exist "%~1" (
  call :say   Could not move %~1 - a program still has a file open
  set "MOVE_FAILED=1"
) else (
  call :say   Moved %~1
)
exit /b 0

:leftover
if exist "%ProgramFiles%\%~1\%~2" (
  call :say   %ProgramFiles%\%~1 still has %~2 - left in place
  exit /b 0
)
if /i "%~1"=="topbar" (
  call :topbar_orphan
  exit /b 0
)
call :aside "%ProgramFiles%\%~1" programfiles-%~1
exit /b 0

:topbar_orphan
if not exist "%ProgramFiles%\topbar" exit /b 0
if not exist "%OLD%" mkdir "%OLD%" >nul 2>&1
for /l %%R in (1,1,3) do (
  if exist "%ProgramFiles%\topbar" (
    move "%ProgramFiles%\topbar" "%OLD%\programfiles-topbar" >>"%LOG%" 2>&1
    if exist "%ProgramFiles%\topbar" timeout /t 2 /nobreak >nul
  )
)
if not exist "%ProgramFiles%\topbar" (
  call :say   Moved %ProgramFiles%\topbar
  exit /b 0
)
if exist "%ProgramFiles%\topbar\topbar.exe" (
  call :say   topbar.exe reappeared after rollback; stopping before settings are moved
  set "MOVE_FAILED=1"
  exit /b 0
)
call :say   Warning: leftover topbar directory could not be moved; leaving it in place
tasklist /fi "IMAGENAME eq topbar.exe" >>"%LOG%" 2>&1
exit /b 0

:say
echo(%*
>>"%LOG%" echo(%*
exit /b 0

:blank
echo.
>>"%LOG%" echo.
exit /b 0

:builds
>>"%LOG%" echo installed builds:
for %%D in ("%ProgramFiles%\WinRust" "%ProgramFiles%\topbar" "%ProgramFiles%\rust-explorer" "%ProgramFiles%\rust-settings" "%ProgramFiles%\rs-search" "%ProgramFiles%\rtaskmgr" "%ProgramFiles%\winrust-disk" "%ProgramFiles%\photoview" "%ProgramFiles%\rust-shortcuts" "%ProgramFiles%\wintools" "%ProgramFiles%\rust-picker") do (
  if exist "%%~D" for %%F in ("%%~D\*.exe" "%%~D\*.dll") do (
    >>"%LOG%" echo   %%~F  %%~zF bytes  %%~tF
    certutil -hashfile "%%~F" SHA256 2>nul | findstr /r /i /c:"^[0-9a-f ][0-9a-f ]*$" >>"%LOG%"
  )
)
exit /b 0

:restart_bar
taskkill /f /im topbar.exe >nul 2>&1
if exist "%ProgramFiles%\topbar\topbar.exe" "%ProgramFiles%\topbar\topbar.exe" --restore >nul 2>&1
timeout /t 1 /nobreak >nul
schtasks /Run /TN "topbar" >nul 2>&1
taskkill /f /im rs-shell.exe >nul 2>&1
schtasks /Run /TN "rs-overlay" >nul 2>&1
tasklist /fi "imagename eq topbar.exe" | find /i "topbar.exe" >nul
if errorlevel 1 start "" "%ProgramFiles%\topbar\topbar.exe"
exit /b 0
