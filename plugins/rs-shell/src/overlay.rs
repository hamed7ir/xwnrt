use crate::autostart::{
    AUTOSTART_DONE, autostart, claim_autostart, expected_autostart, fallback_commands, same_session, store,
    missing_autostart, record_running, session_value, start_night_light,
};
use crate::overlay_boot::{Handoff, claim_supervisor, desktop_window, start_topbar_fast};
use crate::restarts::{PAUSE, Restarts, still_starting};
use crate::schedule;
use crate::shell::{bar_running, bar_up, dir, find_exe, find_explorer_exe, hotkey_loop, log, watch_stray_windows};
use crate::{NO_WINDOW, quiet};
use std::{
    os::windows::process::CommandExt,
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::UI::WindowsAndMessaging::GetShellWindow;
use winrust_common::reg;

/// `rs-shell --overlay`: runs next to explorer.exe, which stays the real shell (Win+D / Win+E / wallpaper / Run keys are
/// its job). Starts topbar and the rust-explorer desktop on top of it and keeps the bar alive. Started from the user's
/// Run key, so it can live in a folder the user owns (Windows stopped starting our own shell at logon).
/// The rust-explorer plugin's "replace Explorer" switch (HKCU\Software\rs-shell\ReplaceExplorer = 1).
pub(crate) fn replace_on() -> bool {
    winrust_common::reg::get_dword(r"HKCU\Software\rs-shell", "ReplaceExplorer") == Some(1)
}

/// Wallpaper/desktop organisers need Explorer's actual shell, not a second Progman
/// painted over it. NativeDesktop overrides replacement AND suppresses our desktop.
/// Keeping Explorer alive alone would still leave two competing desktop surfaces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DesktopPolicy {
    pub(crate) replace: bool,
    pub(crate) custom_desktop: bool,
    pub(crate) warm: bool,
}

impl DesktopPolicy {
    pub(crate) fn new(replace: bool, native: bool) -> Self {
        Self::with_warm(replace, native, false)
    }

    pub(crate) fn with_warm(replace: bool, native: bool, warm: bool) -> Self {
        let warm = warm && !native;
        Self { replace: replace && !native && !warm, custom_desktop: !native, warm }
    }
}

/// True when Windows provides `ShellAppRuntime.exe` (Win10 1809+ / Win11).
/// Absent on Windows 10 Build 15035 (ARM32), where killing Explorer breaks UWP/Store apps.
fn has_shell_app_runtime() -> bool {
    std::env::var_os("SystemRoot")
        .map(|r| PathBuf::from(r).join(r"System32\ShellAppRuntime.exe").exists())
        .unwrap_or(false)
}

/// Warm hidden Explorer mode: keeps `explorer.exe` alive as the real shell for UWP/Store apps
/// while placing WinRust's `rs-desktop` on top and hiding Explorer's taskbar/desktop underneath.
/// Enabled automatically when `ShellAppRuntime.exe` is absent (15035 ARM32) unless opted out via
/// `HKCU\Software\rs-shell\WarmShell = 0`.
pub(crate) fn warm_shell() -> bool {
    replace_on() && !has_shell_app_runtime() && reg::get_dword(r"HKCU\Software\rs-shell", "WarmShell") != Some(0)
}

mod warm_chrome {
    use std::ffi::c_void;
    use std::ptr::null_mut;
    use windows_sys::core::BOOL;
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, EnumWindows, FindWindowW, GetClassNameW, GetMessageW, GetShellWindow,
        GetWindow, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible, SetTimer,
        SetWindowPos, ShowWindowAsync, TranslateMessage, CHILDID_SELF, EVENT_OBJECT_SHOW, GW_HWNDPREV,
        MSG, OBJID_WINDOW, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSENDCHANGING,
        SWP_NOSIZE, SW_HIDE, WM_TIMER,
    };

    const WINEVENT_OUTOFCONTEXT: u32 = 0;
    const CORE: &str = "Windows.UI.Core.CoreWindow";
    const MULTITASK: &str = "MultitaskingViewFrame";

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    fn pid_of(h: HWND) -> u32 {
        let mut p = 0u32;
        unsafe { GetWindowThreadProcessId(h, &mut p) };
        p
    }

    fn shell_pid() -> Option<u32> {
        let h = unsafe { GetShellWindow() };
        if h.is_null() { None } else { Some(pid_of(h)) }
    }

    fn class_of(h: HWND) -> String {
        let mut buf = [0u16; 64];
        let n = unsafe { GetClassNameW(h, buf.as_mut_ptr(), buf.len() as i32) };
        if n <= 0 { String::new() } else { String::from_utf16_lossy(&buf[..n as usize]) }
    }

    fn title_of(h: HWND) -> String {
        let mut buf = [0u16; 128];
        let n = unsafe { GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32) };
        if n <= 0 { String::new() } else { String::from_utf16_lossy(&buf[..n as usize]) }
    }

    fn is_action_center_or_taskview(h: HWND) -> bool {
        let cls = class_of(h);
        if cls == MULTITASK {
            return true;
        }
        if cls != CORE {
            return false;
        }
        if !winrust_common::proc::exe_name(pid_of(h))
            .is_some_and(|n| n.eq_ignore_ascii_case("ShellExperienceHost.exe"))
        {
            return false;
        }
        matches!(
            title_of(h).to_lowercase().as_str(),
            "action center"
                | "notification center"
                | "new notification"
                | "центр уведомлений"
                | "アクション センター"
                | "central de ações"
                | "操作中心"
                | "task view"
                | "представление задач"
                | "タスク ビュー"
                | "visão de tarefas"
                | "任务视图"
        )
    }

    fn suppress_one_shell_overlay(h: HWND) {
        if is_action_center_or_taskview(h) && unsafe { IsWindowVisible(h) != 0 } {
            crate::shell::log(&format!("warm: hiding Windows overlay window {:X}", h as usize));
            unsafe { ShowWindowAsync(h, SW_HIDE) };
        }
    }

    pub(super) fn suppress_shell_overlays() {
        for cls in [CORE, MULTITASK] {
            for h in top_level(cls) {
                suppress_one_shell_overlay(h);
            }
        }
    }

    fn top_level(cls: &str) -> Vec<HWND> {
        struct Ctx<'a> { cls: &'a str, out: Vec<HWND> }
        unsafe extern "system" fn cb(h: HWND, lp: LPARAM) -> BOOL {
            let ctx = unsafe { &mut *(lp as *mut Ctx) };
            if class_of(h).eq_ignore_ascii_case(ctx.cls) {
                ctx.out.push(h);
            }
            1
        }
        let mut ctx = Ctx { cls, out: Vec::new() };
        unsafe { EnumWindows(Some(cb), &mut ctx as *mut Ctx as LPARAM) };
        ctx.out
    }

    fn place_under(h: HWND, after: HWND) {
        if after.is_null() || h == after || unsafe { GetWindow(h, GW_HWNDPREV) } == after {
            return;
        }
        unsafe {
            SetWindowPos(
                h,
                after,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOSENDCHANGING | SWP_ASYNCWINDOWPOS,
            );
        }
    }

    pub(super) fn suppress_explorer_chrome() {
        let Some(sp) = shell_pid() else { return };
        let ours = unsafe { FindWindowW(wide("Progman").as_ptr(), wide("rs-desktop").as_ptr()) };
        let ours = if !ours.is_null() && pid_of(ours) != sp { ours } else { null_mut() };
        // When topbar is running, let topbar alone hide Explorer's taskbar so two processes never
        // ping-pong ShowWindow/SetWindowPos on Shell_TrayWnd (which stalls Explorer's UI thread and
        // leaves UWP apps frozen on Build 15035). Never call SetWindowPos(Shell_TrayWnd, Progman):
        // stripping WS_EX_TOPMOST from Shell_TrayWnd makes Explorer repeatedly re-show it.
        if !crate::shell::bar_up() {
            for cls in ["Shell_TrayWnd", "Shell_SecondaryTrayWnd"] {
                for t in top_level(cls).into_iter().filter(|&h| pid_of(h) == sp) {
                    if unsafe { IsWindowVisible(t) } != 0 {
                        unsafe { ShowWindowAsync(t, SW_HIDE) };
                    }
                }
            }
        }
        if !ours.is_null() {
            for cls in ["Progman", "WorkerW"] {
                for d in top_level(cls).into_iter().filter(|&h| pid_of(h) == sp && h != ours) {
                    if unsafe { IsWindowVisible(d) } != 0 {
                        place_under(d, ours);
                    }
                }
            }
        }
    }

    unsafe extern "system" fn on_show(
        _hook: *mut c_void, _event: u32, h: HWND, object: i32, child: i32, _thread: u32, _time: u32,
    ) {
        if object == OBJID_WINDOW && child == CHILDID_SELF as i32 && !h.is_null() {
            suppress_one_shell_overlay(h);
            if Some(pid_of(h)) == shell_pid() {
                let cls = class_of(h);
                if cls == "Progman" || cls == "WorkerW" || (!crate::shell::bar_up() && cls.starts_with("Shell_TrayWnd")) {
                    suppress_explorer_chrome();
                }
            }
        }
    }

    pub(super) fn start() {
        std::thread::spawn(|| unsafe {
            #[link(name = "user32", kind = "raw-dylib")]
            unsafe extern "system" {
                fn SetWinEventHook(
                    event_min: u32, event_max: u32, module: *mut c_void,
                    callback: Option<unsafe extern "system" fn(*mut c_void, u32, HWND, i32, i32, u32, u32)>,
                    process: u32, thread: u32, flags: u32,
                ) -> *mut c_void;
            }
            crate::shell::log("warm hidden Explorer chrome watch starting");
            suppress_explorer_chrome();
            suppress_shell_overlays();
            SetWinEventHook(EVENT_OBJECT_SHOW, EVENT_OBJECT_SHOW, null_mut(), Some(on_show), 0, 0, WINEVENT_OUTOFCONTEXT);
            SetTimer(null_mut(), 1, 4000, None);
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                if msg.message == WM_TIMER {
                    suppress_explorer_chrome();
                    suppress_shell_overlays();
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        });
    }
}

/// Ends the Explorer that runs as the shell (started without arguments). Folder windows (started with a path) and the COM
/// host (`/factory ... -Embedding`) are other explorer.exe processes and keep running.
fn kill_shell_explorer() {
    let n = winrust_common::proc::kill_shell_explorers();
    log(&format!("explorer shell stopped: {n}"));
}

/// Store apps (Settings, Calculator) need the immersive shell services Explorer hosted (#242). ShellAppRuntime provides them
/// without an Explorer shell and must run with the desktop user's normal token: an elevated copy breaks UWP COM activation.
pub(crate) fn start_app_runtime() {
    if winrust_common::settings::explorer_shell() { return; } // any other shell window (the topbar's, our desktop's) hosts no Store apps
    let Some(root) = std::env::var_os("SystemRoot") else { return };
    let runtime = PathBuf::from(root).join(r"System32\ShellAppRuntime.exe");
    if !runtime.exists() || winrust_common::proc::pids("ShellAppRuntime.exe").into_iter().any(same_session) { return; }
    winrust_common::settings::suppress_runtime_run();
    log(&format!("ShellAppRuntime spawn (user token) -> {}", winrust_common::launch::executable_args(&runtime, &[])));
}

/// Gives the user Explorer back (with a normal, not elevated, token: the shell must never run elevated).
pub(crate) fn start_shell_explorer() {
    let r = winrust_common::proc::start_shell_explorer();
    log(&format!("explorer shell started -> {:?}", r.map(|_| ())));
}

/// True whenever an `explorer.exe` process or shell desktop already exists (avoids spawning a second
/// `explorer.exe` when PEB cmdline reads fail at logon, which would open a visible File Explorer window).
fn explorer_process_present() -> bool {
    !winrust_common::proc::pids("explorer.exe").is_empty() || winrust_common::settings::explorer_shell()
}

/// Use the same desktop-session launcher as other WinRust programs: inheriting
/// an elevated overlay's token can break packaged shell experiences.
fn start_native_explorer() {
    let started = winrust_common::launch::program(r"C:\Windows\explorer.exe");
    log(&format!("native explorer start requested: {started}"));
}

pub(crate) fn overlay() {
    winrust_common::launch::detach_console();
    if !claim_supervisor() {
        log("overlay already running: duplicate start skipped");
        return;
    }
    let policy = DesktopPolicy::with_warm(
        replace_on(),
        reg::get_dword(r"HKCU\Software\rs-shell", "NativeDesktop") == Some(1),
        warm_shell(),
    );
    let replace = policy.replace;
    log(&format!("overlay start (replace explorer: {replace}, native desktop: {}, warm shell: {})", !policy.custom_desktop, policy.warm));
    if !policy.custom_desktop || policy.warm {
        // When Winlogon is already launching Explorer at sign-in, wait briefly instead of launching a second
        // `explorer.exe` (a second bare launch turns into a visible File Explorer folder window on the desktop).
        let _ = winrust_common::settings::wait_for_explorer(Duration::from_secs(6));
        if !explorer_process_present() {
            start_native_explorer();
        }
    }
    // Explorer kept as the shell: it must be up before the bar and our desktop (each waits for it too), or it never becomes the
    // shell; and the watch below must not count the waiting bar as one that keeps dying
    if !replace {
        let t = Instant::now();
        let ok = winrust_common::settings::wait_for_explorer(Duration::from_secs(45));
        log(&format!("explorer shell {} after {} s", if ok { "up" } else { "not up" }, t.elapsed().as_secs()));
    }
    if replace { watch_stray_windows(); } // Explorer is ended below: keep its dialogs on screen (#191)
    let wp = thread::spawn(|| winrust_common::wallpaper::bmp(false)); // the BMP the desktop window paints; the system wallpaper stays Explorer's
    start_night_light();
    schedule::apply(); // the Night Light schedule saved in rust-settings (#1831), also at logon
    start_topbar_fast();
    // Win+I / Win+E / Win+D live in reshell: its Run entry may be missing (another account's HKCU), and without it Explorer's own Win+I
    // fails once the shell is gone. A second copy exits at once (one hook per session).
    let hk = find_exe("reshell.exe");
    if hk.exists() { log(&format!("reshell spawn -> {:?}", quiet(&hk).spawn().map(|_| ()))); }
    let _ = wp.join(); // the BMP conversion (only on a fresh install or a new wallpaper) finishes before the desktop paints it
    let desktop = find_explorer_exe().unwrap_or_else(|| dir().join("rust-explorer.exe"));
    let up = || !desktop_window().is_null();
    if policy.custom_desktop && desktop.exists() && !up() {
        let ok = winrust_common::launch::executable_args(&desktop, &["--desktop"]);
        log(&format!("desktop spawn (user token) -> {ok}"));
    }
    if policy.warm {
        warm_chrome::start();
    }
    if replace {
        // Explorer is being replaced: this thread watches, the main one owns Win+D / Win+E
        thread::spawn(move || overlay_watch(policy, desktop, up));
        hotkey_loop();
    } else {
        overlay_watch(policy, desktop, up);
    }
}

/// Keeps topbar and the desktop alive. With `replace` it also ends the shell Explorer once both are up, and gives it back
/// (so the user is never left without a shell) if the bar will not stay up.
fn overlay_watch(policy: DesktopPolicy, desktop: PathBuf, up: impl Fn() -> bool) {
    let replace = policy.replace;
    let mut native_retry = Instant::now();
    let (mut misses, mut dmiss, mut killed) = (0, 0, false);
    let mut missing = None; // since when the bar has no window
    let mut handoff = Handoff::default();
    let mut runtime_check: Option<Instant> = None;
    let began = Instant::now();
    let (mut bar, mut desk, mut desk_rest) = (Restarts::new(began), Restarts::new(began), began); // desk_rest: no desktop is started before
    let (mut list, expected) = if replace {
        let list = autostart();
        let (expected, untracked) = expected_autostart(&list);
        log(&format!("autostart to watch: {} exe(s) {:?}, {} other entr(ies)", expected.len(), expected, untracked));
        (list, expected)
    } else {
        (Vec::new(), Vec::new())
    };
    let mut pending = if replace && !session_value(AUTOSTART_DONE) { store::enabled() } else { vec![] };
    let mut seen_procs = std::collections::HashSet::new();
    loop {
        // Poll every second until the handoff so the bar and the desktop only need ~3 s of stable checks before
        // Explorer is ended; after that the slower 3 s watch is enough.
        thread::sleep(if replace && !killed { Duration::from_secs(1) } else { Duration::from_secs(3) });
        schedule::apply(); // turns Night Light on and off at the user's times while the session runs
        if (!policy.custom_desktop || policy.warm) && native_retry.elapsed() >= Duration::from_secs(15) {
            native_retry = Instant::now();
            if !explorer_process_present() { start_native_explorer(); }
            if policy.warm { warm_chrome::suppress_explorer_chrome(); }
        }
        if replace && !killed {
            let processes = winrust_common::proc::list();
            record_running(&mut seen_procs, &processes);
            store::observe(&mut pending, &processes);
            // Hand over as soon as the bar and the desktop have been stable for three checks in a row (`replace`
            // implies `custom_desktop` via `DesktopPolicy::new`): waiting for Explorer's serial Run/Startup pass
            // keeps a second Progman alive while live-wallpaper apps attach to it (#1232), and the overlay starts
            // every missing entry itself right after the handover.
            if handoff.ready() {
                let missing = missing_autostart(&expected, &seen_procs);
                log(&format!("handoff to WinRust desktop (after {} s, not running: {:?})", began.elapsed().as_secs(), missing));
                kill_shell_explorer();
                killed = true;
                // Also with no Explorer to end: one that never became the shell ran no Run entry (#2954).
                thread::sleep(Duration::from_millis(600));
                // Pre-create rs-desktop's WorkerW before any autostart app runs so a live wallpaper app finds
                // its host window on the first try.
                let progman = desktop_window();
                if !progman.is_null() {
                    use windows_sys::Win32::UI::WindowsAndMessaging::{SendMessageTimeoutW, SMTO_ABORTIFHUNG};
                    let mut res: usize = 0;
                    unsafe { SendMessageTimeoutW(progman, 0x052C, 0xD, 1, SMTO_ABORTIFHUNG, 1000, &mut res) };
                }
                let markers = claim_autostart();
                log(&format!("autostart markers: {markers:?}"));
                let processes = winrust_common::proc::list();
                record_running(&mut seen_procs, &processes);
                store::observe(&mut pending, &processes);
                let missing_cmds = fallback_commands(std::mem::take(&mut list), &seen_procs, markers);
                if !pending.is_empty() {
                    start_app_runtime();
                    runtime_check = Some(Instant::now());
                }
                // Keep the heavy launches 800 ms apart on one worker, even on Store-only sign-ins.
                if !missing_cmds.is_empty() || !pending.is_empty() {
                    let tasks = std::mem::take(&mut pending);
                    thread::spawn(move || store::replay(missing_cmds, tasks));
                }
                crate::runonce::start_hkcu_run_once(replace);
            }
        }
        // The runtime can exit later, leaving Snipping Tool's clipboard formats without image data.
        // Once Explorer has ended, a shell window does not mean the runtime is up: the topbar can own it, and then no Store app opens.
        if replace && runtime_check.is_none_or(|last| last.elapsed() >= Duration::from_secs(30))
            && (unsafe { GetShellWindow().is_null() } || (killed && !winrust_common::settings::explorer_lent()))
        {
            start_app_runtime();
            runtime_check = Some(Instant::now());
        }
        // after we ended Explorer, a shell Explorer is back only because Settings needs it (common/src/settings.rs ends our
        // desktop for that and brings it back when Settings closes): a desktop raised under it leaves Store apps cloaked
        // asked only when the desktop is missing: a process snapshot plus a PEB read per explorer.exe every 3 s was for nothing
        // the marker first: Settings sets it before it ends our desktop, so the gap until Explorer shows up is covered too
        let lent = || winrust_common::settings::explorer_lent() || (replace && killed && !winrust_common::proc::shell_explorers().is_empty());
        dmiss = if policy.custom_desktop && desktop.exists() && !up() && !lent() { dmiss + 1 } else { 0 };
        if dmiss >= 2 && Instant::now() >= desk_rest && !desk.allow(Instant::now()) {
            log("overlay: the desktop keeps dying, left alone for 5 minutes");
            (desk_rest, dmiss) = (Instant::now() + PAUSE, 0);
        }
        if dmiss >= 2 && Instant::now() >= desk_rest { let ok = winrust_common::launch::executable_args(&desktop, &["--desktop"]); log(&format!("desktop respawn (user token) -> {ok}")); dmiss = 0; }
        // After we ended the shell Explorer, a stray one may come back (Settings, an app, or a restart). End it again,
        // unless it is only lent by Settings. Kill promptly (no long cooldown) so a stray never stays visible for more
        // than one 3 s poll tick; the tick itself bounds how often we act.
        if replace && killed && !winrust_common::settings::explorer_lent() {
            let explorers = winrust_common::proc::shell_explorers();
            if !explorers.is_empty() {
                log(&format!("stray shell explorer detected: {}", explorers.len()));
                kill_shell_explorer();
            }
        }
        if bar_up() { (misses, missing) = (0, None); continue; }
        misses += 1;
        if misses < 2 || still_starting(*missing.get_or_insert_with(Instant::now), Instant::now(), bar_running) { continue; }
        if !bar.allow(Instant::now()) {
            // the bar will not stay up: give the system's taskbar (and, if we ended it, Explorer) back and stop
            restore_and_exit(
                replace,
                || { let _ = quiet(find_exe("topbar.exe")).arg("--restore").creation_flags(NO_WINDOW).status(); },
                start_shell_explorer,
                || log("overlay: topbar keeps dying, system shell restored"),
                std::process::exit,
            );
        }
        log("topbar respawn via scheduled task"); // a failed start counts as one of the tries
        start_topbar_fast();
        misses = 0;
    }
}

/// Restores the taskbar (and Explorer when replaced) and exits the process so `hotkey_loop()` does not stay alive (#2725).
fn restore_and_exit<R>(replace: bool, restore_bar: impl FnOnce(), restore_shell: impl FnOnce(), on_done: impl FnOnce(), exit: impl FnOnce(i32) -> R) -> R {
    restore_bar(); if replace { restore_shell(); } on_done(); exit(0)
}

/// Windows will not start a shell from a folder the user can write to (a boot from %LOCALAPPDATA% fell back to explorer),
/// so the copy in Program Files is only a loader: it runs the real rs-shell from %LOCALAPPDATA%\plugin-launcher\bin, which
/// can be updated without admin. true = the user-folder shell took over (the loader must not run the shell logic as well).
/// A missing copy or one that dies within 3 s (it started nothing yet) leaves false: the loader then does the job itself.
pub(crate) fn bootstrap() -> bool {
    let Ok(base) = std::env::var("LOCALAPPDATA") else { return false };
    let real = PathBuf::from(base).join(r"plugin-launcher\bin\rs-shell.exe");
    let me = std::env::current_exe().and_then(|p| p.canonicalize()).ok();
    let age = |p: &PathBuf| p.metadata().and_then(|m| m.modified()).ok();
    // an older user copy is a leftover (nothing writes there any more): the installed shell runs itself
    if !real.exists() || real.canonicalize().ok() == me || age(&real) < std::env::current_exe().ok().as_ref().and_then(age) {
        return false;
    }
    let t = Instant::now();
    match quiet(&real).spawn() {
        Ok(mut child) => {
            log(&format!("loader: started {}", real.display()));
            let _ = child.wait();
            t.elapsed() > Duration::from_secs(3)
        }
        Err(e) => {
            log(&format!("loader: cannot start {}: {e}", real.display()));
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::restore_and_exit;
    use std::cell::RefCell;

    #[test]
    fn restore_and_exit_stops_process_after_restoring_shell_when_replacing() {
        let steps = RefCell::new(Vec::new());
        let code = restore_and_exit(
            true,
            || steps.borrow_mut().push("topbar"),
            || steps.borrow_mut().push("explorer"),
            || steps.borrow_mut().push("log"),
            |c| { steps.borrow_mut().push("exit"); c },
        );
        assert_eq!(code, 0);
        assert_eq!(*steps.borrow(), vec!["topbar", "explorer", "log", "exit"]);
    }

    #[test]
    fn restore_and_exit_skips_explorer_when_not_replacing() {
        let steps = RefCell::new(Vec::new());
        let code = restore_and_exit(
            false,
            || steps.borrow_mut().push("topbar"),
            || steps.borrow_mut().push("explorer"),
            || steps.borrow_mut().push("log"),
            |c| { steps.borrow_mut().push("exit"); c },
        );
        assert_eq!(code, 0);
        assert_eq!(*steps.borrow(), vec!["topbar", "log", "exit"]);
    }
}

