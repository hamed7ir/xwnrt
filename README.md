# winrust-next

![winrust-rt poster](https://github.com/hamed7ir/vlc-rt/raw/main/branding/poster-3.0.24.png)

this is our arm32 fork of [WinRust](https://github.com/Lemxy/WinRust), synced with upstream **0.8.2**. our first beta is **0.0.8.2**. we made it because we want a real windows-style shell on old arm tablets like the surface 2 and other windows rt 8.1 / windows 10 arm32 devices. upstream is x64 only and their updater would put x64 binaries on arm machines, so we took the source and built it for arm32 ourselves.

this repo is **arm32 only** for now. x64, x86 and arm64 will come in next releases when we have time and machines to test.

## what is working

- a real taskbar with start menu, search, tray icons, clock, calendar, quick settings and the touch keyboard / touchpad buttons.
- four start menu models: windows 11 (default), windows 10 tiles, windows 8.1 full screen, and windows 7 style.
- live tiles for windows 10 and 8.1 from windows notifications, feed files and built-in calendar/clock faces.
- the windows 8.1 charms: charm bar from the right edge, app switcher from the left edge, search charm and action center.
- our own right-click menu and our own open/save file picker, so programs stop using the old windows dialogs.
- file manager (rust-explorer), task manager, photo viewer, disk usage (wiztree), settings, search and run box.
- glass / blur theming: windows blur, winrust own blur, live blur, frosted glass, with accent colour and per-part switches.
- arm32 build with static crt, runs on windows 10 15035 and windows rt 8.1.

## what we fixed from upstream

- all window title bars, borders and caption buttons now follow the winrust theme and accent colour on windows 10 1809+ / windows 11.
- start menus actually start apps, can be resized, and tiles can be moved and resized.
- uwp / store apps can be launched and explorer is lent back when they close.
- installer works with uac off and rolls back safely when something is missing.
- context menu does not show windows' own duplicate items and has "new file" entries.
- dark scrollbars everywhere on 15035.
- many small crashes and race fixes on arm32.

## how to install

1. get the latest `winrust-rt-ui-kit*.7z` from [releases](../../releases).
2. extract it on your arm32 windows device.
3. right-click `fresh-install.cmd` and choose **run as administrator**.
4. say yes to the file manager so you get the winrust menu and picker.
5. turn the picker on with `picker-on.cmd` if you want programs to use our file dialogs.

if the screen ends up without a taskbar, press ctrl+alt+del, run `explorer.exe` from task manager, then run `WinRust.exe` and press **remove winrust**.

to uninstall, close winrust and any open or save dialogs, then run
`uninstall.cmd` as administrator from the extracted kit. It switches back
to the stock file dialogs, removes the installed components and moves
your settings to `%ProgramData%\winrust-old`. If you enabled the optional
[edge gesture policy](docs/native-desktop.md#edge-gestures), restore it
separately with the same helper and backup you used to set it.

## how to build

you need the custom toolchain we use:

- rustc-rt24 and cargo-rt24 (our arm32 rust toolchain)
- rt2.4 lld-link
- msvc 14.44.35207 with arm libraries
- windows sdk 10.0.19041 arm um/ucrt and 10.0.26100 host headers / x64 libs

run from this repo:

```powershell
# main programs + plugins
powershell -ExecutionPolicy Bypass -File tools\build.ps1 -Profile thin

# search
powershell -ExecutionPolicy Bypass -File tools\build.ps1 -Profile thin -Search

# picker
powershell -ExecutionPolicy Bypass -File ui\tools\build-picker.ps1 -Profile thin

# make the kit
powershell -ExecutionPolicy Bypass -File tools\make-kit.ps1 -N 28 -Profile thin
```

the arm32 patches for windows-sys, windows, ntapi and native-windows-gui are in `vendor-rt/` and applied by `tools\prep-vendor.ps1`.

## contributing

we cannot make this good by ourselves. if you have an arm tablet, try it and tell us what breaks. pull requests are welcome. one fix or one feature per pr, built and tested with `cargo test --workspace` where it works. if you fix something on a real device, a screenshot or a `collect.cmd` log is worth a lot.

please open an issue first for big changes so we do not waste your time.

## license

mit or apache-2.0, same as upstream. see `LICENSE-MIT` and `LICENSE-APACHE`.

## thanks

this work was done with help from ai: kimi and claude. we kept the human decisions and the device testing, but the code, the organisation and the release script were written together with them.
