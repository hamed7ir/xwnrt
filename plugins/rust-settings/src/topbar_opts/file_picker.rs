//! The optional xwnrt Open / Save / folder picker, separate from upstream's Open-only companion.
//! Registration is machine-wide and is performed only by rust-picker.exe's fixed --register/--unregister modes.
use std::path::PathBuf;

const CLSID: &str = r"HKLM\SOFTWARE\Classes\CLSID";
const OPEN_DIALOG: &str = "{DC1C5A9C-E88A-4dde-A5A1-60F82A20AEF7}";
const SAVE_DIALOG: &str = "{C0B4E2F3-BA21-4773-8DBA-335EC946EB8B}";
const OUR_OPEN: &str = "{6E2A1D3C-5B84-4F2E-9C71-0A3D8E5F4B21}";
const OUR_SAVE: &str = "{6E2A1D3C-5B84-4F2E-9C71-0A3D8E5F4B22}";

fn redirects(dialog: &str, ours: &str) -> bool {
    winrust_common::reg::get_text(&format!(r"{CLSID}\{dialog}\TreatAs"), "")
        .is_some_and(|v| v.eq_ignore_ascii_case(ours))
}

pub(super) fn enabled() -> bool {
    redirects(OPEN_DIALOG, OUR_OPEN) && redirects(SAVE_DIALOG, OUR_SAVE)
}

fn picker_exe() -> PathBuf {
    PathBuf::from(winrust_common::launch::program_files_dir()).join(r"rust-picker\rust-picker.exe")
}

/// Stops upstream's companion through its own named event and disables only its logon entry.
/// Its executable and picker-on.cmd remain available; no picker files are deleted.
fn stop_upstream() {
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::Threading::{CreateEventW, SetEvent},
    };
    let name = crate::wide(r"Local\WinRust.OpenPicker.Stop");
    unsafe {
        let event = CreateEventW(std::ptr::null(), 1, 0, name.as_ptr());
        if !event.is_null() {
            SetEvent(event);
            CloseHandle(event);
        }
    }
    winrust_common::reg::delete_value(r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run", "WinRustPicker");
}

fn apply(on: bool) -> bool {
    let exe = picker_exe();
    if !exe.is_file() {
        return false;
    }
    let ok = std::process::Command::new(exe)
        .arg(if on { "--register" } else { "--unregister" })
        .status()
        .is_ok_and(|s| s.success());
    if ok && on {
        stop_upstream();
    }
    ok && enabled() == on
}

/// Elevated helper entry point. No arbitrary executable or command arguments are accepted.
pub(crate) fn run_cli(on: bool) -> i32 {
    if apply(on) { 0 } else { 1 }
}

pub(super) fn toggle() {
    let on = !enabled();
    std::thread::spawn(move || {
        let result = if winrust_common::proc::elevated() { Some(apply(on)) } else { elevate(on) };
        if result == Some(true) && on {
            // Also cover UAC answered as another administrator: this process owns the original user's Run key/session.
            stop_upstream();
        }
        let message = match result {
            Some(true) if on => t!(
                "Выбор файлов xwnrt включён для открытия, сохранения и папок. Upstream-компаньон остановлен, но его файлы и picker-on.cmd сохранены.",
                "xwnrt file picker enabled for Open, Save and folder dialogs. The upstream companion was stopped; its files and picker-on.cmd were kept."
            ),
            Some(true) => t!(
                "Выбор файлов xwnrt выключен. Диалоги Windows снова активны; upstream-компаньон по-прежнему доступен через picker-on.cmd.",
                "xwnrt file picker disabled. Windows' own dialogs are active; the upstream companion remains available with picker-on.cmd."
            ),
            Some(false) if on => t!(
                "Не удалось включить выбор файлов xwnrt. Запустите custom-picker-on.cmd от администратора и проверьте picker-register.log.",
                "Could not enable the xwnrt file picker. Run custom-picker-on.cmd as administrator and check picker-register.log."
            ),
            Some(false) => t!(
                "Не удалось выключить выбор файлов xwnrt. Запустите custom-picker-off.cmd от администратора и проверьте picker-register.log.",
                "Could not disable the xwnrt file picker. Run custom-picker-off.cmd as administrator and check picker-register.log."
            ),
            None => t!("Отменено", "Cancelled"),
        };
        crate::note(message.into());
    });
}

/// Runs `rust-settings.exe --file-picker 0|1` elevated and waits away from the UI thread.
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
        crate::wide(if on { "--file-picker 1" } else { "--file-picker 0" }),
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
