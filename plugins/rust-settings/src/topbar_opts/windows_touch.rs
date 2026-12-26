//! Windows' own touch edge gestures (Widgets from the left, notifications from the right).
//! This is the documented device-wide Edge UI policy, separate from WinRust's configurable edge gestures.

const KEY: &str = r"HKLM\SOFTWARE\Policies\Microsoft\Windows\EdgeUI";
const VALUE: &str = "AllowEdgeSwipe";

pub(super) fn enabled() -> bool {
    winrust_common::reg::get_dword(KEY, VALUE) != Some(0)
}

fn apply(on: bool) -> bool {
    if on {
        // Not configured is Windows' default (allowed), and does not leave a local policy behind.
        winrust_common::reg::delete_existing_value(KEY, VALUE).is_ok()
    } else {
        winrust_common::reg::set_dword(KEY, VALUE, 0)
    }
}

/// Elevated helper entry point. No arbitrary arguments or commands are accepted.
pub(crate) fn run_cli(on: bool) -> i32 {
    if apply(on) { 0 } else { 1 }
}

pub(super) fn toggle() {
    let on = !enabled();
    std::thread::spawn(move || {
        // Try directly first: Settings is often started by the elevated bar. A standard-user launch gets one UAC prompt.
        let result = if apply(on) { Some(true) } else { elevate(on) };
        let message = match result {
            Some(true) if on => t!(
                "Системные свайпы от краёв включены. Перезапустите Explorer или перезайдите в Windows.",
                "Windows edge swipes enabled. Restart Explorer or sign out and back in to apply."
            ),
            Some(true) => t!(
                "Системные свайпы от краёв выключены (Виджеты и уведомления). Перезапустите Explorer или перезайдите в Windows.",
                "Windows edge swipes disabled (Widgets and notifications). Restart Explorer or sign out and back in to apply."
            ),
            Some(false) => t!("Windows не разрешила изменить политику свайпов", "Windows did not allow the edge-swipe policy to be changed"),
            None => t!("Отменено", "Cancelled"),
        };
        crate::note(message.into());
    });
}

/// Runs `rust-settings.exe --edge-swipe 0|1` elevated and waits away from the UI thread.
/// None means that the user cancelled UAC.
fn elevate(on: bool) -> Option<bool> {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, ERROR_CANCELLED, GetLastError},
        System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject},
        UI::Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW},
    };
    let me = std::env::current_exe().ok()?;
    let (verb, exe, args) = (
        crate::wide("runas"),
        crate::wide(&me.to_string_lossy()),
        crate::wide(if on { "--edge-swipe 1" } else { "--edge-swipe 0" }),
    );
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOCLOSEPROCESS;
    (info.lpVerb, info.lpFile, info.lpParameters) = (verb.as_ptr(), exe.as_ptr(), args.as_ptr());
    unsafe {
        if ShellExecuteExW(&mut info) == 0 {
            return (GetLastError() != ERROR_CANCELLED).then_some(false);
        }
        if info.hProcess.is_null() {
            return Some(false);
        }
        WaitForSingleObject(info.hProcess, INFINITE);
        let mut code = 1u32;
        GetExitCodeProcess(info.hProcess, &mut code);
        CloseHandle(info.hProcess);
        Some(code == 0)
    }
}
