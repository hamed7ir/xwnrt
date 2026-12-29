# xwnrt

![xwnrt poster](docs/branding/poster.png)

xwnrt is our fork of [WinRust](https://github.com/Lemxy/WinRust), rebased on `0.9.0`. **xwnrt 0.9.0 runs on both Windows 11 x64 and Windows 10 ARM32 (Build 15035 / Surface 2).**

## what you get

- **four GPU-accelerated start models**: windows 8.1-style full screen (with art styles, tile groups, and live tiles), windows 10, windows 11 with pinned folders, and windows 7 — running on hardware D3D11/D2D (including FL 9_1 on Tegra 4), with a global **Live tiles on Start** toggle and automatic windows start pin import.
- **charms & app switcher**: windows 8.1 charms from the right edge and app switcher from the left edge, with search, settings, notifications (including build 15035 support), and wi-fi charm panes (inline wi-fi connect with password visibility toggle) plus a quick settings flyout.
- **modern context menu & file picker**: our windows 11-style right-click menu and custom system file picker (with a built-in **Windows dialog** button to open the native dialog on demand), both enabled by default.
- **full desktop suite**: rust file explorer (custom title bar, tabs, dark scrollbars), task manager, settings, search, photo viewer, disk usage, shortcuts, and wintools.
- **windows blur, acrylic & mica**: native desktop blur and glass themes with accent color sync across apps, plus GPU adapter selection in settings.

## install

1. download the archive for your platform from [releases](https://github.com/hamed7ir/xwnrt/releases) and extract it:
   - **Windows 11 x64**: `xwnrt-0.9.0-win11-x64-beta2.7z`
   - **Windows 10 ARM32 (Build 15035 / Surface 2)**: `xwnrt-0.9.0-arm32-beta1.7z`
2. right-click `install.cmd` and choose **run as administrator**.
3. to uninstall and restore the stock windows shell, right-click `uninstall.cmd` and choose **run as administrator**. if you ever end up without a taskbar, press `ctrl+alt+del`, run `explorer.exe` from task manager, then run `uninstall.cmd`.

## build

- **x64**: standard `x86_64-pc-windows-msvc` rust toolchain (`scripts\build-all.ps1`).
- **arm32**: `thumbv7a-pc-windows-msvc` (`rustc-rt24` / `cargo-rt24` + `lld-link`, static CRT, `cortex-a9`, Windows 10 ARM SDK).

## license & thanks

mit or apache-2.0, same as upstream (`LICENSE-MIT` and `LICENSE-APACHE`). thanks to [Lemxy/WinRust](https://github.com/Lemxy/WinRust) for the upstream base.
