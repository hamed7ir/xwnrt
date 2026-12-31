# xwnrt

![xwnrt 0.9.1 poster with a Surface 2 photograph, fullscreen Start, Charms and the optional file picker](docs/branding/xwnrt-0.9.1.webp)

[Browse all 11 screenshots, including AppSwitcher](https://hamed7ir.github.io/xwnrt/#screenshots)

xwnrt is a Rust shell replacement built on [WinRust](https://github.com/Lemxy/WinRust). It brings a Windows 8.1-inspired fullscreen Start screen, WinRT/UWP live tiles, Charms and an edge AppSwitcher to **Windows 11 x64** and **Windows 10 ARM32 Build 15035**.

## What you get

- **Four GPU-accelerated Start layouts.** Switch between fullscreen 8.1, Windows 10, Windows 11 and Windows 7. Start 8.1 supports art backgrounds, tile groups, All Apps and alphabet jump.
- **Live and customizable tiles.** Compatible WinRT and UWP apps can show tile updates and badges. Customize tile icons, names and colors, or turn off live updates and labels.
- **Charms and AppSwitcher.** Open Search, Settings, Notifications and Wi-Fi from the right edge. Switch apps from the left edge.
- **A desktop suite.** WinRust Explorer with tabs, NTFS search, Task Manager, disk analysis, PhotoView, Shortcuts and WinTools.
- **Optional shell features.** Configure Start rendering, tile effects, glass, context menus and the file picker. The custom picker has a **Windows dialog** button for opening the native picker.

## Install

1. Download the matching archive from [GitHub Releases](https://github.com/hamed7ir/xwnrt/releases) and extract it completely.
   - **Windows 11 x64** · `xwnrt-0.9.1-win11-x64.7z`
   - **Windows 10 ARM32 Build 15035 / Surface 2** · `xwnrt-0.9.1-arm32.7z`
2. Right-click `install.cmd` and select **Run as administrator**.
3. **Restart Windows after installation** to complete the shell transition.

To restore the stock Windows shell, run `uninstall.cmd` as administrator. If the taskbar is missing, open Task Manager with **Ctrl+Alt+Del** and run `explorer.exe`.

## Report an issue

Use the [xwnrt issue tracker](https://github.com/hamed7ir/xwnrt/issues/new/choose) for fork features, regressions, and platform-specific bugs such as ARM32 compatibility. Check the release notes for known issues and include your xwnrt version, Windows build, architecture, and reproduction steps.

If you can reproduce the issue in WinRust, or your suggestion is for a shared WinRust feature, please use the [upstream issue tracker](https://github.com/HuhDept/WinRust/issues). If you're unsure or cannot run upstream on your device, file it here and say what you tested. We bring relevant upstream fixes into xwnrt when we sync the fork.

## Build

- **x64** · Standard `x86_64-pc-windows-msvc` Rust toolchain with `scripts\build-all.ps1`.
- **ARM32** · `thumbv7a-pc-windows-msvc` with `rustc-rt24`, `cargo-rt24`, `lld-link`, the static CRT, Cortex-A9 and Windows 10 ARM SDK libraries.

## License and thanks

MIT or Apache-2.0. See `LICENSE-MIT` and `LICENSE-APACHE`.

Thanks to the Windows RT community for device testing, Lemxy and the WinRust contributors for the upstream shell, and Madelena's Metrology Start Menu for inspiring some Start and tile changes. [Open Surface RT](https://open-rt.gitbook.io/open-surfacert) · [WinRust](https://github.com/Lemxy/WinRust) · [Metrology Start Menu](https://github.com/Madelena/Metrology-Start-Menu)
