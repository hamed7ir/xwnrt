# xwnrt

![xwnrt poster](docs/branding/poster.png)

xwnrt is our fork of [WinRust](https://github.com/Lemxy/WinRust), now rebased on `0.9.0`. **xwnrt 0.9.0 Beta 1 runs on Windows 11 x64 now — the ARM32 version is next.**

## what you get

- **four GPU-accelerated start models**: windows 8.1-style full screen (with art styles, tile groups, and live tiles), windows 10, windows 11 with pinned folders, and windows 7 — automatically importing your existing windows start pins.
- **charms & app switcher**: windows 8.1 charms from the right edge and app switcher from the left edge, with search, settings, and wi-fi charm panes (inline wi-fi connect with password visibility toggle) plus a quick settings flyout.
- **modern context menu & file picker**: our windows 11-style right-click menu and custom system file picker (with a built-in **Windows dialog** button to open the native dialog on demand), both enabled by default.
- **full desktop suite**: rust file explorer (custom title bar, tabs, dark scrollbars), task manager, settings, search, photo viewer, disk usage, shortcuts, and wintools.
- **windows blur, acrylic & mica**: native desktop blur and glass themes with accent color sync across apps, plus GPU adapter selection in settings.

## install (windows 11 x64 beta 1)

1. download `xwnrt-0.9.0-beta1-win11-x64.7z` from [releases](https://github.com/hamed7ir/xwnrt/releases) and extract it.
2. right-click `install.cmd` and choose **run as administrator**.
3. to uninstall and restore the stock windows shell, right-click `uninstall.cmd` and choose **run as administrator**. if you ever end up without a taskbar, press `ctrl+alt+del`, run `explorer.exe` from task manager, then run `uninstall.cmd`.

## arm32 status

the earlier `0.0.8` arm32 beta remains available in [releases](https://github.com/hamed7ir/xwnrt/releases). bringing the `0.9.0` codebase to arm32 is next.

## build

build the workspace and plugins with the standard x64 rust toolchain (`x86_64-pc-windows-msvc`). `scripts\build-all.ps1` builds the plugins and packages them into `WinRust.exe`.

## license & thanks

mit or apache-2.0, same as upstream (`LICENSE-MIT` and `LICENSE-APACHE`). thanks to [Lemxy/WinRust](https://github.com/Lemxy/WinRust) for the upstream base.
