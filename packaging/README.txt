xwnrt 0.9.1 (Windows 11 x64 & Windows 10 ARM32 Build 15035)
===========================================================

xwnrt is a fork of WinRust rebased on 0.9.1, supporting both Windows 11 x64
and Windows 10 ARM32 Build 15035 (Surface 2).

Install
-------
1. Extract the entire archive to a folder.
2. Right-click install.cmd and choose "Run as administrator".
3. Follow the prompt. Any previous WinRust/xwnrt settings are moved to a
   backup folder under %ProgramData%\winrust-old\ (nothing is deleted).

What is enabled by default
--------------------------
- Full xwnrt suite: Taskbar/Start/Charms (topbar), File Explorer replacement,
  Task Manager, Settings, NTFS Search, Photo Viewer, Disk Usage, Shortcuts,
  and WinTools.
- GPU-accelerated Start (8.1 / 10 / 11 / 7 models) with live tiles and
  automatic Windows Start pin import.
- Windows 11-style right-click context menu.
- Custom xwnrt system file picker (includes a "Windows dialog" button to open
  the native Windows dialog whenever needed).
- Auto-update is OFF.

Optional scripts
----------------
- custom-picker-off.cmd : Turn OFF the custom xwnrt file picker.
- custom-picker-on.cmd  : Turn ON the custom xwnrt file picker.
- restore-taskbar.cmd   : Restore the stock Windows taskbar immediately.
- uninstall.cmd         : Full clean uninstall and restore stock Windows shell.

Windows 10 ARM32 (Build 15035) note
-----------------------------------
Windows 10 Build 15035 ARM32 has a known AppInfo bug where a missing
EnableAutoApproveIntegrityContinuity value causes consent.exe broker launch
to fail with "The parameter is incorrect" when UAC (EnableLUA=1) is enabled.
install.cmd sets EnableAutoApproveIntegrityContinuity=0 on Build 15035 (and
leaves it set on uninstall) so full native UAC stays working without disabling
EnableLUA. Windows 11 x64 UAC settings are never touched.

Recovery
--------
If you ever end up without a taskbar, press Ctrl+Alt+Del, open Task Manager,
choose "Run new task", type explorer.exe, and then run uninstall.cmd as
administrator.

Source & License
----------------
See BUILD-INFO.txt for the exact Git commit and binary SHA-256 hashes.
Licensed under MIT OR Apache-2.0 (see LICENSE-MIT and LICENSE-APACHE).
