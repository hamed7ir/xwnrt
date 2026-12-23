# Native desktop mode

`rs-shell --overlay` keeps the Windows Explorer desktop while running the
WinRust taskbar and tools. WinRust Next enables this by default so Store apps
keep their normal Windows host and closing one does not switch desktops.
Wallpaper engines and desktop organisers can also use Explorer's desktop window
hierarchy.

Setting `ReplaceExplorer=0` alone still starts the WinRust desktop over Explorer.
`NativeDesktop=1` suppresses both its initial launch and its watchdog restart,
and prevents the overlay and Store launcher from ending Explorer. Desktop
backgrounds and icons use WinRust's themed context menus, with Explorer's own
commands running inside them. The desktop hook closes menus on outside clicks,
right-clicking selects the target icon, and command completion does not force a
refresh. An explicit Refresh row refreshes Explorer's desktop view. Folder and
drive associations open WinRust Explorer, including its This PC page, and the
other installed tools remain available.

## Change the desktop model

Use **Windows desktop and faster Store apps (next sign-in)** in Bar settings >
Windows and monitors or WinRust Settings > Personalization, then sign out and
back in. The setting can also be changed as the desktop user:

```powershell
New-Item 'HKCU:\Software\rs-shell' -Force | Out-Null
New-ItemProperty 'HKCU:\Software\rs-shell' -Name NativeDesktop -PropertyType DWord -Value 1 -Force
```

Save your work, sign out, and sign back in. This gives Explorer and Windows input
services a normal session startup; changing this value does not transfer a
running desktop between shells. The overlay still uses its existing logon task.
`NativeDesktop=1` takes precedence over `ReplaceExplorer=1` without changing that
saved preference. The normal desktop is kept alive if Explorer exits; the
WinRust taskbar remains supervised by the overlay as before.

To use the custom WinRust desktop instead, turn off the settings switch above or
set `NativeDesktop` to `0`, then sign out and back in. The existing
`ReplaceExplorer` preference applies again. `rs-shell --dry-run` prints the
selected desktop policy.

## Edge gestures

WinRust sets the per-window `PKEY_EdgeGesture_DisableTouchWhenFullscreen` property
on discovered app windows to ask Windows not to consume their edge gestures while
they are active. WinRust continues to read the digitizer through raw input for its
left app switcher and right charms. This does not change a machine registry policy.
Kit 49 briefly used `EdgeUI/AllowEdgeSwipe`; newer installers only restore that
experiment's saved baseline and never apply the policy again.

On Windows build 15035, the kit's optional `test-edge-policy-15035.cmd` turns
off native swipe UI on all screen edges. Run it as administrator, choose **1**,
then reboot. WinRust receives new touches in a narrow strip on each side of the
primary display, so they open the switcher or Charms without dragging the app
or desktop beneath. The Surface 2 test confirmed that Task View no longer
flashes and virtual desktop switching still works. The setting does not
disable the virtual desktop service. To restore the previous policy, use the
same helper with its original backup, choose **2**, and reboot.

## Validation and limits

Tested locally on Windows 10 22H2 with a primary 2560x1440 monitor and a 1920x1080
monitor to its left, Wallpaper Engine, and Tencent DeskGo. The user confirmed
that animated wallpapers returned and desktop context menus became the Windows
menus. Window inspection found two Wallpaper Engine render windows attached to
Explorer's WorkerW and no WinRust desktop process; DeskGo's desktop rectangle
also matched the negative origin of the virtual screen.

This mode uses Explorer instead of implementing every third-party desktop API
in rust-explorer. It does not repair rust-explorer's live-wallpaper hosting.
An IME candidate-window failure and Settings activation error were reported in
the same session after a live shell hand-off. A clean sign-in and IME regression
testing are still required; wallpaper recovery is not evidence that all shell
experiences work. No IME preferences are changed by this patch.
