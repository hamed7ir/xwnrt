# xwnrt

![xwnrt poster](docs/branding/poster.png)

this is our arm32 fork of [WinRust](https://github.com/Lemxy/WinRust), now named xwnrt. we made it because we wanted a real windows-style shell on arm tablets like the surface 2 (windows rt 8.1 / windows 10 arm32). upstream is x64 only, so we took the source and built it for arm32 ourselves.

our arm beta is `0.0.8` (`0.0.8-beta.64`, arm32 beta 3 — faster 8.1 start open and smooth home/all-apps finger scrolling, on-screen keyboard fix in search, picker click hotfix). **this beta is for windows 10 arm32 build 15035 only** (like a surface 2 running windows 10) — windows rt 8.1 is not supported.

## what you get

- four start models: windows 8.1-style full screen (with our art styles and tile groups), windows 10, windows 11 with folders, and windows 7.
- live tiles for store apps, and a big smooth app logo when a tile has no live content. tile names can be switched off.
- the windows 8.1 charms from the right edge and app switcher from the left edge, with settings and wi-fi charm panes (inline wi-fi connect & password) and a quick settings flyout.
- our own right-click menu and file picker, plus rust explorer, task manager, photo viewer, disk usage, settings and run.
- glass and blur themes with accent colour and per-part switches.

## install (arm32 beta)

1. download `xwnrt-0.0.8-arm32-beta.3.7z` from [releases](https://github.com/hamed7ir/xwnrt/releases) and extract it on your arm32 device.
2. right-click `fresh-install.cmd` and choose **run as administrator**.
3. turn on our file picker with `picker-on.cmd` if you want programs to use our file dialogs.

the package is clean: just `WinRust.exe`, the install/uninstall scripts and the picker files — no test tools and no log collectors. if something breaks, open an issue here and describe it (only share logs you have looked at yourself).

to uninstall, run `uninstall.cmd` as administrator. if you ever end up without a taskbar, press ctrl+alt+del, run `explorer.exe` from task manager, then run `WinRust.exe` and press **remove winrust**.

## build

you need an arm32 rust toolchain (we use `rustc-rt24` / `cargo-rt24` with static crt, rt2.4 lld-link, msvc 14.44 arm libs and the windows arm sdk). inside this repo, `scripts\build-all.ps1` builds the plugins and links them into one self-contained `WinRust.exe`. our offline arm32 cross-build scripts and patched vendor crates live in the outer workspace and are not all tracked here yet.

## license & thanks

mit or apache-2.0, same as upstream (`LICENSE-MIT` and `LICENSE-APACHE`). thanks to [Lemxy/WinRust](https://github.com/Lemxy/WinRust) for the base.

we made this with help from kimi and claude. the decisions and the real-device testing were ours.
