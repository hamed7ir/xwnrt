@echo off
setlocal enableextensions disabledelayedexpansion
set "PATH=%SystemRoot%\System32;%SystemRoot%"
set "KEY=HKLM\SOFTWARE\Policies\Microsoft\Windows\EdgeUI"
set "VALUE=AllowEdgeSwipe"
set "BACKUP=%~dp0edge-policy-before-%COMPUTERNAME%.txt"

ver | findstr /l /c:".15035" >nul
if errorlevel 1 (
  echo This test is for Windows build 15035 only.
  pause
  exit /b 1
)
whoami /groups | findstr /l /c:"S-1-16-12288" /c:"S-1-16-16384" >nul
if errorlevel 1 (
  echo Right-click this script and run it as administrator on the Surface.
  pause
  exit /b 1
)

echo Current policy:
reg query "%KEY%" /v "%VALUE%" 2>nul || echo   Not set.
echo.
echo 1. Apply the test: disable native UI on all Windows touch edges.
echo 2. Restore the previous value.
echo 3. Exit without changes.
choice /c 123 /n /m "Choose 1, 2, or 3: "
if errorlevel 4 goto failed
if errorlevel 3 exit /b 0
if errorlevel 2 goto restore
if not errorlevel 1 exit /b 1

call :readPolicy
if "%STATE%"=="unsupported" goto unsupported
if exist "%BACKUP%" (
  echo A previous test backup exists. Restore it before applying again.
  goto failed
)
>"%BACKUP%" echo %STATE%
if errorlevel 1 goto failed
findstr /x /l /c:"%STATE%" "%BACKUP%" >nul || goto failed
reg add "%KEY%" /v "%VALUE%" /t REG_DWORD /d 0 /f || goto failed
call :readPolicy
if not "%STATE%"=="0" goto failed
echo.
echo Saved previous value in "%BACKUP%". Keep this file with the script.
echo Reboot fully, then run this script again and check that it shows 0x0.
echo Choose 3 to exit, then try both WinRust swipes and switch desktops.
echo Create and remove a spare empty desktop to check the desktop service.
pause
exit /b 0

:restore
if not exist "%BACKUP%" (
  echo No test backup found: "%BACKUP%"
  goto failed
)
call :readPolicy
if "%STATE%"=="unsupported" goto unsupported
findstr /x /l /c:"absent" "%BACKUP%" >nul && goto restoreAbsent
findstr /x /l /c:"0" "%BACKUP%" >nul && goto restoreZero
findstr /x /l /c:"1" "%BACKUP%" >nul && goto restoreOne
goto failed

:restoreAbsent
set "SAVED=absent"
if "%STATE%"=="absent" goto verifyRestore
reg delete "%KEY%" /v "%VALUE%" /f || goto failed
goto verifyRestore

:restoreZero
set "SAVED=0"
goto restoreDword

:restoreOne
set "SAVED=1"

:restoreDword
reg add "%KEY%" /v "%VALUE%" /t REG_DWORD /d %SAVED% /f || goto failed

:verifyRestore
call :readPolicy
if not "%STATE%"=="%SAVED%" goto failed
del "%BACKUP%" || goto failed
echo Previous value restored. Reboot to reload the native gesture policy.
pause
exit /b 0

:readPolicy
set "STATE=absent"
for /f "tokens=1,2,3,*" %%A in ('reg query "%KEY%" /v "%VALUE%" 2^>nul') do (
  if /i "%%A"=="%VALUE%" (
    set "STATE=unsupported"
    if /i "%%B"=="REG_DWORD" (
      if /i "%%C"=="0x0" set "STATE=0"
      if /i "%%C"=="0x1" set "STATE=1"
    )
  )
)
exit /b 0

:unsupported
echo The current policy is not a supported DWORD value. It was left alone.
:failed
echo Test action did not complete. Keep any backup file.
pause
exit /b 1
